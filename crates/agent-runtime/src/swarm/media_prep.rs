use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::stream::{self, StreamExt};
use serde_json::{Value, json};
use solaris_core_ir::{MediaKind, Project, TranscriptWord};
use tokio_util::sync::CancellationToken;

use crate::backend::{BoxFuture, SolarisBackend};
use crate::error::AgentError;
use crate::openrouter::{ContentPart, InputAudioPayload, MediaUrlRef};
use crate::swarm::is_voice_hint;

pub(crate) const SWARM_TRANSCRIBE_CONCURRENCY: usize = 4;
pub(crate) const REFINE_TRANSCRIBE_CONCURRENCY: usize = 3;
const DOC_EXCERPT_CONCURRENCY: usize = 3;
const VIDEO_PREP_CONCURRENCY: usize = 3;
const IMAGE_PREP_CONCURRENCY: usize = 4;

pub(crate) type TranscriptionOutcome = (String, Result<Vec<TranscriptWord>, AgentError>);

/// Transcribes `media_ids` with bounded concurrency (`max_concurrency`), returning outcomes in
/// original input (`media_pool`) order while invoking `on_task_complete(done, total)` as each
/// asset finishes. Cancels promptly when `cancel` is triggered, and isolates per-asset errors.
pub(crate) async fn transcribe_media_batch<F>(
    backend: &dyn SolarisBackend,
    project_id: &str,
    media_ids: Vec<String>,
    max_concurrency: usize,
    cancel: &CancellationToken,
    on_task_complete: F,
) -> Result<Vec<TranscriptionOutcome>, AgentError>
where
    F: Fn(usize, usize) + Send + Sync,
{
    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }
    let total = media_ids.len();
    if total == 0 {
        return Ok(Vec::new());
    }

    let concurrency = max_concurrency.max(1);
    let completed = AtomicUsize::new(0);
    let completed_ref = &completed;
    let on_complete_ref = &on_task_complete;

    let futures: Vec<BoxFuture<'_, TranscriptionOutcome>> = media_ids
        .into_iter()
        .map(|mid| {
            let fut: BoxFuture<'_, TranscriptionOutcome> = Box::pin(async move {
                let res = backend.transcribe_media(project_id, &mid, None).await;
                if !cancel.is_cancelled() {
                    let done = completed_ref.fetch_add(1, Ordering::Relaxed) + 1;
                    on_complete_ref(done, total);
                }
                (mid, res)
            });
            fut
        })
        .collect();

    let mut stream = stream::iter(futures).buffered(concurrency);

    let mut outcomes = Vec::with_capacity(total);
    loop {
        let next_item = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            item = stream.next() => item,
        };
        match next_item {
            Some(outcome) => outcomes.push(outcome),
            None => break,
        }
    }

    Ok(outcomes)
}

/// Fetches up to 3 attached document excerpts with bounded concurrency, preserving `media_pool`
/// order and ignoring per-document errors or empty excerpts.
pub(crate) async fn collect_document_excerpts(
    backend: &dyn SolarisBackend,
    project: &Project,
    cancel: &CancellationToken,
) -> Result<Vec<Value>, AgentError> {
    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }
    let docs: Vec<(String, String)> = project
        .media_pool
        .iter()
        .filter(|m| m.kind == MediaKind::Document && !m.path.is_empty())
        .take(DOC_EXCERPT_CONCURRENCY)
        .map(|m| (m.id.clone(), m.name.clone()))
        .collect();

    if docs.is_empty() {
        return Ok(Vec::new());
    }

    type DocExcerptFuture<'a> = BoxFuture<'a, (String, String, Result<Option<String>, AgentError>)>;

    let project_id = project.id.as_str();
    let futures: Vec<DocExcerptFuture<'_>> = docs
        .into_iter()
        .map(|(doc_id, doc_name)| {
            let fut: DocExcerptFuture<'_> = Box::pin(async move {
                let res = backend
                    .read_document_excerpt(project_id, &doc_id, 3000)
                    .await;
                (doc_id, doc_name, res)
            });
            fut
        })
        .collect();

    let stream = stream::iter(futures).buffered(DOC_EXCERPT_CONCURRENCY);

    let results = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(AgentError::Cancelled),
        collected = stream.collect::<Vec<_>>() => collected,
    };

    let mut attached_documents = Vec::new();
    for (doc_id, doc_name, excerpt_res) in results {
        if let Ok(Some(excerpt)) = excerpt_res
            && !excerpt.trim().is_empty()
        {
            attached_documents.push(json!({
                "id": doc_id,
                "name": doc_name,
                "excerpt": excerpt,
            }));
        }
    }
    Ok(attached_documents)
}

pub(crate) struct PreparedDirectorMedia {
    pub attached_documents: Arc<[Value]>,
    pub video_parts: Vec<ContentPart>,
    pub image_parts: Vec<ContentPart>,
    pub audio_part: Option<ContentPart>,
    pub attached_native_video: bool,
    pub attached_native_audio: bool,
}

/// Prepares Director multimodal inputs (document excerpts, up to 3 video proxies/keyframes, up to
/// 4 images, and 1 voiceover audio clip) concurrently with bounded streams and deterministic
/// ordering. When `prefetched_documents` is `Some`, skips re-reading document files.
pub(crate) async fn prepare_director_media(
    backend: &dyn SolarisBackend,
    project: &Project,
    supports_native_video: bool,
    supports_native_audio: bool,
    max_video_proxy_bytes: usize,
    prefetched_documents: Option<&[Value]>,
    cancel: &CancellationToken,
) -> Result<PreparedDirectorMedia, AgentError> {
    if cancel.is_cancelled() {
        return Err(AgentError::Cancelled);
    }

    let project_id = project.id.as_str();

    let docs_fut = async {
        match prefetched_documents {
            Some(docs) => Ok(Arc::<[Value]>::from(docs.to_vec())),
            None => collect_document_excerpts(backend, project, cancel)
                .await
                .map(Arc::<[Value]>::from),
        }
    };

    let videos_fut = async {
        let videos: Vec<(usize, String, f64)> = project
            .media_pool
            .iter()
            .filter(|m| m.kind == MediaKind::Video && !m.path.is_empty())
            .take(VIDEO_PREP_CONCURRENCY)
            .enumerate()
            .map(|(idx, m)| (idx, m.id.clone(), m.intelligence.duration_sec))
            .collect();

        if videos.is_empty() {
            return Ok::<(Vec<ContentPart>, bool), AgentError>((Vec::new(), false));
        }

        let futures: Vec<BoxFuture<'_, (Vec<ContentPart>, bool)>> = videos
            .into_iter()
            .map(|(vid_idx, media_id, duration_sec)| {
                let fut: BoxFuture<'_, (Vec<ContentPart>, bool)> = Box::pin(async move {
                    let mut parts = Vec::new();
                    let mut attached_this_video_native = false;

                    if vid_idx == 0 && supports_native_video {
                        let proxy_res = backend
                            .prepare_llm_video_proxy(project_id, &media_id, max_video_proxy_bytes)
                            .await;
                        if let Ok(Some(video_b64)) = proxy_res {
                            parts.push(ContentPart::VideoUrl {
                                video_url: MediaUrlRef {
                                    url: format!("data:video/mp4;base64,{video_b64}"),
                                },
                            });
                            attached_this_video_native = true;
                        }
                    }

                    if !attached_this_video_native {
                        let dur = duration_sec.max(1.0);
                        let ts = vec![
                            0.4,
                            (dur * 0.45).min(dur - 0.1),
                            (dur * 0.85).min(dur - 0.1),
                        ];
                        if let Ok(frames) =
                            backend.extract_keyframes(project_id, &media_id, ts).await
                        {
                            for kf in frames.into_iter().take(3) {
                                parts.push(ContentPart::ImageUrl {
                                    image_url: MediaUrlRef {
                                        url: format!("data:image/png;base64,{}", kf.png_base64),
                                    },
                                });
                            }
                        }
                    }

                    (parts, attached_this_video_native)
                });
                fut
            })
            .collect();

        let per_video = stream::iter(futures)
            .buffered(VIDEO_PREP_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;

        let mut video_parts = Vec::new();
        let mut attached_native_video = false;
        for (parts, native) in per_video {
            attached_native_video |= native;
            video_parts.extend(parts);
        }
        Ok((video_parts, attached_native_video))
    };

    let images_fut = async {
        let image_ids: Vec<String> = project
            .media_pool
            .iter()
            .filter(|m| m.kind == MediaKind::Image && !m.path.is_empty())
            .take(IMAGE_PREP_CONCURRENCY)
            .map(|m| m.id.clone())
            .collect();

        if image_ids.is_empty() {
            return Ok::<Vec<ContentPart>, AgentError>(Vec::new());
        }

        type ImageReadFuture<'a> = BoxFuture<'a, Result<Option<(String, String)>, AgentError>>;

        let futures: Vec<ImageReadFuture<'_>> = image_ids
            .into_iter()
            .map(|img_id| {
                let fut: ImageReadFuture<'_> =
                    Box::pin(
                        async move { backend.read_media_image_base64(project_id, &img_id).await },
                    );
                fut
            })
            .collect();

        let results = stream::iter(futures)
            .buffered(IMAGE_PREP_CONCURRENCY)
            .collect::<Vec<_>>()
            .await;

        let mut image_parts = Vec::new();
        for img_res in results {
            if let Ok(Some((mime, b64))) = img_res {
                image_parts.push(ContentPart::ImageUrl {
                    image_url: MediaUrlRef {
                        url: format!("data:{mime};base64,{b64}"),
                    },
                });
            }
        }
        Ok(image_parts)
    };

    let audio_fut = async {
        if !supports_native_audio {
            return Ok::<(Option<ContentPart>, bool), AgentError>((None, false));
        }
        let Some(voice) = project.media_pool.iter().find(|m| {
            m.kind == MediaKind::Audio
                && !m.path.is_empty()
                && (is_voice_hint(&m.role_hint) || !m.intelligence.transcript.is_empty())
        }) else {
            return Ok((None, false));
        };

        let audio_res = backend
            .read_media_audio_base64(project_id, &voice.id, 30.0)
            .await;
        if let Ok(Some((format, data))) = audio_res {
            Ok((
                Some(ContentPart::InputAudio {
                    input_audio: InputAudioPayload { data, format },
                }),
                true,
            ))
        } else {
            Ok((None, false))
        }
    };

    let (
        attached_documents,
        (video_parts, attached_native_video),
        image_parts,
        (audio_part, attached_native_audio),
    ) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(AgentError::Cancelled),
        res = async { tokio::try_join!(docs_fut, videos_fut, images_fut, audio_fut) } => res?,
    };

    Ok(PreparedDirectorMedia {
        attached_documents,
        video_parts,
        image_parts,
        audio_part,
        attached_native_video,
        attached_native_audio,
    })
}

#[cfg(test)]
#[path = "media_prep_tests.rs"]
mod tests;
