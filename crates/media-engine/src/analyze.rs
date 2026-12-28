use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use solaris_core_ir::model::AudioEnergySection;
use solaris_core_ir::{MediaIntelligenceManifest, MediaKind, SmartReframeBox, TimeSpan};

use crate::error::MediaError;
use crate::ffmpeg::MediaToolchain;
use crate::probe::probe_media;

const MAX_WAVEFORM_SAMPLES: usize = 7_200_000; // 30 minutes @ 4 kHz
const WAVEFORM_SAMPLE_RATE: f64 = 4000.0;

pub fn probe_and_analyze_fast(
    toolchain: &MediaToolchain,
    path: &Path,
    kind: MediaKind,
) -> MediaIntelligenceManifest {
    let mut manifest = MediaIntelligenceManifest::default();

    let probe = match probe_media(toolchain, path) {
        Ok(p) => p,
        Err(err) => {
            manifest.analysis_error = Some(err.to_string());
            return manifest;
        }
    };

    manifest.analyzed = true;
    manifest.duration_sec = probe.duration_sec;
    manifest.width = probe.width;
    manifest.height = probe.height;
    manifest.fps = probe.fps;
    manifest.codec = probe.codec;
    manifest.color_space = probe.color_space;
    manifest.is_log_footage = probe.is_log_footage;
    manifest.has_audio = probe.has_audio;
    manifest.default_reframe = estimate_default_reframe(probe.width, probe.height);

    let run_audio = probe.has_audio || kind == MediaKind::Audio;
    let run_scene = kind == MediaKind::Video && probe.duration_sec > 0.5;
    let dur_opt = (probe.duration_sec > 0.0).then_some(probe.duration_sec);

    let (audio_res, scene_res) = match (run_audio, run_scene) {
        (true, true) => std::thread::scope(|s| {
            let scene_handle = s.spawn(|| detect_scene_cuts(toolchain, path, 12.0));
            let audio = analyze_audio_combined(toolchain, path, 96, -35.0, 0.25, dur_opt);
            let scene = scene_handle.join().unwrap_or_else(|_| {
                Err(MediaError::ProcessFailed(
                    "scene detection thread panicked".to_string(),
                ))
            });
            (Some(audio), Some(scene))
        }),
        (true, false) => (
            Some(analyze_audio_combined(
                toolchain, path, 96, -35.0, 0.25, dur_opt,
            )),
            None,
        ),
        (false, true) => (None, Some(detect_scene_cuts(toolchain, path, 12.0))),
        (false, false) => (None, None),
    };

    if let Some(Ok(combined)) = audio_res {
        manifest.waveform_peaks = combined.intelligence.waveform_peaks;
        manifest.beats = combined.intelligence.beats;
        manifest.bpm = combined.intelligence.bpm;
        manifest.bpm_confidence = combined.intelligence.bpm_confidence;
        manifest.downbeats_sec = combined.intelligence.downbeats_sec;
        manifest.energy_sections = combined.intelligence.energy_sections;
        manifest.sfx_peak_onset_sec = combined.intelligence.sfx_peak_onset_sec;
        manifest.sfx_tail_decay_sec = combined.intelligence.sfx_tail_decay_sec;
        manifest.silences = combined.silences;
        manifest.integrated_lufs = combined.integrated_lufs;
    }

    if let Some(Ok(cuts)) = scene_res {
        manifest.scene_cuts = cuts;
    }

    manifest
}

/// Estimates a default 9:16 subject-centered smart reframe crop for landscape visual media.
pub fn estimate_default_reframe(
    width: Option<u32>,
    height: Option<u32>,
) -> Option<SmartReframeBox> {
    let (w, h) = (width? as f64, height? as f64);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let aspect = w / h;
    let target_9x16 = 9.0 / 16.0;
    if aspect <= target_9x16 + 0.05 {
        return Some(SmartReframeBox {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        });
    }
    let crop_w = (target_9x16 / aspect).clamp(0.2, 1.0);
    let crop_x = ((1.0 - crop_w) * 0.5).clamp(0.0, 1.0 - crop_w);
    Some(SmartReframeBox {
        x: (crop_x * 10000.0).round() / 10000.0,
        y: 0.0,
        width: (crop_w * 10000.0).round() / 10000.0,
        height: 1.0,
    })
}

pub fn detect_scene_cuts(
    toolchain: &MediaToolchain,
    path: &Path,
    threshold: f64,
) -> Result<Vec<f64>, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let clamped_t = threshold.clamp(3.0, 60.0);
    let filter = format!("scale=320:-2,scdet=t={clamped_t:.1},metadata=print:key=lavfi.scd.time");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-an", "-i"])
        .arg(path)
        .args(["-vf", &filter, "-f", "null", "-"])
        .output()?;

    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(stderr.to_string()));
    }
    Ok(parse_scdet_stderr(&stderr))
}

pub fn parse_scdet_stderr(stderr: &str) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for line in stderr.lines() {
        if let Some(pos) = line.find("lavfi.scd.time=") {
            let val = line[pos + "lavfi.scd.time=".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(t) = token.parse::<f64>()
                && t.is_finite()
                && t > 0.05
                && cuts.last().is_none_or(|&prev| (t - prev).abs() >= 0.25)
            {
                cuts.push((t * 1000.0).round() / 1000.0);
            }
        }
    }
    cuts
}

pub fn parse_silencedetect_stderr_with_duration(
    stderr: &str,
    total_duration_sec: Option<f64>,
) -> Vec<TimeSpan> {
    let mut spans = Vec::new();
    let mut current_start: Option<f64> = None;

    for line in stderr.lines() {
        if let Some(pos) = line.find("silence_start:") {
            let val = line[pos + "silence_start:".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(t) = token.parse::<f64>()
                && t.is_finite()
            {
                current_start = Some(t.max(0.0));
            }
        } else if let Some(pos) = line.find("silence_end:") {
            let val = line[pos + "silence_end:".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(end) = token.parse::<f64>()
                && end.is_finite()
                && let Some(start) = current_start.take()
            {
                let clamped_end = end.max(0.0);
                if clamped_end > start {
                    spans.push(TimeSpan {
                        start_sec: start,
                        end_sec: clamped_end,
                    });
                }
            }
        }
    }

    if let (Some(start), Some(total)) = (current_start, total_duration_sec)
        && total.is_finite()
        && total > start
    {
        spans.push(TimeSpan {
            start_sec: start,
            end_sec: total,
        });
    }

    spans
}

pub fn parse_ebur128_integrated_lufs(stderr: &str) -> Option<f64> {
    let mut last_i: Option<f64> = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("I:")
            && let Some(token) = rest.split_whitespace().next()
            && let Ok(val) = token.parse::<f64>()
            && val.is_finite()
        {
            last_i = Some(val);
        }
    }
    last_i
}

#[derive(Debug, Clone, Default)]
pub struct AudioAnalysisResult {
    pub waveform_peaks: Vec<f32>,
    pub beats: Vec<f64>,
    pub bpm: Option<f64>,
    pub bpm_confidence: Option<f64>,
    pub downbeats_sec: Vec<f64>,
    pub energy_sections: Vec<AudioEnergySection>,
    pub sfx_peak_onset_sec: Option<f64>,
    pub sfx_tail_decay_sec: Option<f64>,
}

#[derive(Debug, Clone, Default)]
pub struct CombinedAudioAnalysis {
    pub intelligence: AudioAnalysisResult,
    pub silences: Vec<TimeSpan>,
    pub integrated_lufs: Option<f64>,
}

/// Reads little-endian `f32` PCM samples from `reader`, capping stored samples at
/// `MAX_WAVEFORM_SAMPLES` while draining the stream to EOF so FFmpeg never blocks on stdout.
fn read_f32le_pcm_samples(reader: &mut impl Read) -> Result<Vec<f32>, std::io::Error> {
    let mut samples: Vec<f32> = Vec::new();
    let mut buf = [0u8; 65_536];
    let mut carry = [0u8; 4];
    let mut carry_len = 0usize;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if samples.len() >= MAX_WAVEFORM_SAMPLES {
            continue;
        }
        let mut slice = &buf[..n];
        if carry_len > 0 {
            let need = 4 - carry_len;
            if slice.len() >= need {
                carry[carry_len..4].copy_from_slice(&slice[..need]);
                if samples.len() < MAX_WAVEFORM_SAMPLES {
                    samples.push(f32::from_le_bytes(carry));
                }
                slice = &slice[need..];
                carry_len = 0;
            } else {
                carry[carry_len..carry_len + slice.len()].copy_from_slice(slice);
                carry_len += slice.len();
                continue;
            }
        }
        let (chunks, rem) = slice.as_chunks::<4>();
        for b in chunks {
            if samples.len() >= MAX_WAVEFORM_SAMPLES {
                break;
            }
            samples.push(f32::from_le_bytes(*b));
        }
        if !rem.is_empty() {
            carry[..rem.len()].copy_from_slice(rem);
            carry_len = rem.len();
        }
    }

    Ok(samples)
}

/// Decodes audio once via a dual-output FFmpeg `-filter_complex` graph (`asplit=2`),
/// emitting capped 4 kHz mono `f32le` PCM on stdout while measuring full-duration
/// `silencedetect` and `ebur128` loudness on stderr.
pub fn analyze_audio_combined(
    toolchain: &MediaToolchain,
    path: &Path,
    bucket_count: usize,
    noise_db: f64,
    min_duration_sec: f64,
    total_duration_sec: Option<f64>,
) -> Result<CombinedAudioAnalysis, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let filter_complex = format!(
        "[0:a]asplit=2[a_pcm][a_an];\
         [a_pcm]aresample=4000,aformat=sample_fmts=flt:channel_layouts=mono[pcm];\
         [a_an]silencedetect=n={noise_db}dB:d={min_duration_sec},ebur128=framelog=verbose[an]"
    );

    let mut child = Command::new(ffmpeg)
        .args(["-hide_banner", "-vn", "-i"])
        .arg(path)
        .args([
            "-filter_complex",
            &filter_complex,
            "-map",
            "[pcm]",
            "-t",
            "1800",
            "-f",
            "f32le",
            "pipe:1",
            "-map",
            "[an]",
            "-f",
            "null",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    // Drain stderr concurrently on a background thread so FFmpeg can never deadlock on a full pipe.
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });

    let samples = if let Some(mut stdout) = child.stdout.take() {
        read_f32le_pcm_samples(&mut stdout)?
    } else {
        Vec::new()
    };

    let status = child.wait()?;
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(MediaError::ProcessFailed(stderr_text));
    }

    let intelligence = analyze_audio_samples(&samples, WAVEFORM_SAMPLE_RATE, bucket_count);
    let silences = parse_silencedetect_stderr_with_duration(&stderr_text, total_duration_sec);
    let integrated_lufs = parse_ebur128_integrated_lufs(&stderr_text);

    Ok(CombinedAudioAnalysis {
        intelligence,
        silences,
        integrated_lufs,
    })
}

pub fn compute_peaks_from_f32_samples(samples: &[f32], bucket_count: usize) -> Vec<f32> {
    if samples.is_empty() || bucket_count == 0 {
        return Vec::new();
    }
    let n = samples.len();
    let buckets = bucket_count.min(n);
    let mut peaks = Vec::with_capacity(buckets);
    for i in 0..buckets {
        let start = (i * n) / buckets;
        let end = (((i + 1) * n) / buckets).max(start + 1).min(n);
        let peak = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|s| s.abs().clamp(0.0, 1.0))
            .fold(0.0_f32, f32::max);
        peaks.push(peak);
    }
    peaks
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// In-place radix-2 Cooley-Tukey FFT. `real.len()` must be a power of two.
fn fft_radix2(real: &mut [f64], imag: &mut [f64]) {
    let n = real.len();
    debug_assert!(n.is_power_of_two() && imag.len() == n);

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            real.swap(i, j);
            imag.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle_step = -2.0 * std::f64::consts::PI / len as f64;
        let (w_sin, w_cos) = angle_step.sin_cos();
        for start in (0..n).step_by(len) {
            let mut wr = 1.0_f64;
            let mut wi = 0.0_f64;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let tr = wr * real[v_idx] - wi * imag[v_idx];
                let ti = wr * imag[v_idx] + wi * real[v_idx];
                real[v_idx] = real[u_idx] - tr;
                imag[v_idx] = imag[u_idx] - ti;
                real[u_idx] += tr;
                imag[u_idx] += ti;
                let next_wr = wr * w_cos - wi * w_sin;
                wi = wr * w_sin + wi * w_cos;
                wr = next_wr;
            }
        }
        len <<= 1;
    }
}

struct SpectralOnsetCurve {
    flux: Vec<f64>,
    bass: Vec<f64>,
    hop: usize,
}

/// Computes a 4-band log-magnitude spectral-flux onset envelope and bass energy curve.
fn compute_spectral_flux(samples: &[f32], sample_rate: f64) -> Option<SpectralOnsetCurve> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }
    let win = ((sample_rate * 0.064).round() as usize)
        .next_power_of_two()
        .clamp(64, 2048);
    let hop = (win / 4).max(16);
    if samples.len() < win {
        return None;
    }

    let hann: Vec<f64> = (0..win)
        .map(|i| {
            let phase = 2.0 * std::f64::consts::PI * i as f64 / (win - 1).max(1) as f64;
            0.5 * (1.0 - phase.cos())
        })
        .collect();

    let num_frames = (samples.len() - win) / hop + 1;
    let half_bins = win / 2;
    let bin_hz = sample_rate / win as f64;
    let band_weights = [1.2_f64, 1.0, 1.0, 1.1];

    let mut re = vec![0.0_f64; win];
    let mut im = vec![0.0_f64; win];
    let mut prev_log = [0.0_f64; 4];
    let mut raw_flux = Vec::with_capacity(num_frames);
    let mut bass = Vec::with_capacity(num_frames);

    for frame_idx in 0..num_frames {
        let start = frame_idx * hop;
        for i in 0..win {
            let s = samples[start + i];
            let clean = if s.is_finite() { f64::from(s) } else { 0.0 };
            re[i] = clean * hann[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);

        let mut bands = [0.0_f64; 4];
        for k in 1..=half_bins {
            let mag = re[k].hypot(im[k]);
            let freq = k as f64 * bin_hz;
            let b = if freq < 150.0 {
                0
            } else if freq < 500.0 {
                1
            } else if freq < 1200.0 {
                2
            } else {
                3
            };
            bands[b] += mag;
        }

        let mut log_bands = [0.0_f64; 4];
        let mut frame_flux = 0.0_f64;
        for b in 0..4 {
            log_bands[b] = (1.0 + 10.0 * (bands[b] / win as f64)).ln();
            if frame_idx > 0 {
                frame_flux += band_weights[b] * (log_bands[b] - prev_log[b]).max(0.0);
            } else {
                frame_flux += band_weights[b] * log_bands[b];
            }
        }
        prev_log = log_bands;
        raw_flux.push(frame_flux);
        bass.push(log_bands[0]);
    }

    // Local moving-mean subtraction to suppress steady-state background energy
    let radius = 10usize;
    let mut flux = vec![0.0_f64; raw_flux.len()];
    for i in 0..raw_flux.len() {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius + 1).min(raw_flux.len());
        let mean = raw_flux[lo..hi].iter().sum::<f64>() / (hi - lo).max(1) as f64;
        flux[i] = (raw_flux[i] - 0.85 * mean).max(0.0);
    }

    Some(SpectralOnsetCurve { flux, bass, hop })
}

/// Estimates tempo (BPM) and confidence in `[0.0, 1.0]` via normalized autocorrelation.
fn estimate_bpm_autocorrelation(
    flux: &[f64],
    sample_rate: f64,
    hop: usize,
) -> (Option<f64>, Option<f64>) {
    let fps = sample_rate / hop as f64;
    let duration_sec = (flux.len() * hop) as f64 / sample_rate;
    if duration_sec < 1.5 || flux.len() < 16 {
        return (None, None);
    }

    let max_flux = flux.iter().copied().fold(0.0_f64, f64::max);
    if max_flux < 1e-4 {
        return (None, None);
    }

    let min_lag = ((60.0 * fps / 185.0).floor() as usize).max(2);
    let max_lag = ((60.0 * fps / 55.0).ceil() as usize).min(flux.len() / 2);
    if min_lag >= max_lag {
        return (None, None);
    }

    let mean = flux.iter().sum::<f64>() / flux.len() as f64;
    let zm: Vec<f64> = flux.iter().map(|&v| v - mean).collect();

    let mut acf = vec![0.0_f64; max_lag + 1];
    for lag in min_lag..=max_lag {
        let n = zm.len() - lag;
        let mut num = 0.0_f64;
        let mut den_a = 0.0_f64;
        let mut den_b = 0.0_f64;
        for i in 0..n {
            let a = zm[i];
            let b = zm[i + lag];
            num += a * b;
            den_a += a * a;
            den_b += b * b;
        }
        let denom = (den_a * den_b).sqrt();
        acf[lag] = if denom > 1e-12 {
            (num / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    let mut best_lag = min_lag;
    let mut best_score = f64::NEG_INFINITY;
    for lag in min_lag..=max_lag {
        let bpm = 60.0 * fps / lag as f64;
        let prior = (-0.5 * ((bpm.log2() - 120.0_f64.log2()) / 0.75).powi(2)).exp();
        let double_lag = if lag * 2 <= max_lag {
            acf[lag * 2].max(0.0)
        } else {
            0.0
        };
        let half_lag = if lag / 2 >= min_lag {
            acf[lag / 2].max(0.0)
        } else {
            0.0
        };
        let harmonic = 0.70 * acf[lag] + 0.20 * double_lag + 0.10 * half_lag;
        let score = harmonic * (0.85 + 0.15 * prior);
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    let raw_conf = acf[best_lag].clamp(0.0, 1.0);
    if raw_conf < 0.12 {
        return (None, None);
    }

    // Parabolic interpolation around best_lag for sub-frame precision
    let refined_lag = if best_lag > min_lag && best_lag < max_lag {
        let y0 = acf[best_lag - 1];
        let y1 = acf[best_lag];
        let y2 = acf[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-9 {
            let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
            best_lag as f64 + delta
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let bpm = ((60.0 * fps / refined_lag) * 10.0).round() / 10.0;
    (Some(bpm), Some(round3(raw_conf)))
}

/// DP beat tracking + 4/4 downbeat phase selection.
fn track_beats_and_downbeats_dp(
    flux: &[f64],
    bass: &[f64],
    sample_rate: f64,
    hop: usize,
    bpm: Option<f64>,
) -> (Vec<f64>, Vec<f64>) {
    let max_flux = flux.iter().copied().fold(0.0_f64, f64::max);
    if max_flux < 1e-4 || flux.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let norm_flux: Vec<f64> = flux.iter().map(|&v| v / max_flux).collect();

    let beat_frames: Vec<usize> = if let Some(bpm_val) = bpm {
        let fps = sample_rate / hop as f64;
        let period = (60.0 * fps / bpm_val).max(2.0);
        let tau_min = (0.5 * period).round().max(1.0) as usize;
        let tau_max = (1.5 * period).round().max(tau_min as f64 + 1.0) as usize;
        let alpha = 2.0_f64;

        let mut dp = vec![0.0_f64; norm_flux.len()];
        let mut backptr = vec![None::<usize>; norm_flux.len()];

        for t in 0..norm_flux.len() {
            let mut best_prev_score = 0.0_f64;
            let mut best_prev = None;
            if t >= tau_min {
                let max_tau = tau_max.min(t);
                for tau in tau_min..=max_tau {
                    let prev_t = t - tau;
                    let penalty = alpha * (tau as f64 / period).ln().powi(2);
                    let cand = dp[prev_t] - penalty;
                    if cand > best_prev_score {
                        best_prev_score = cand;
                        best_prev = Some(prev_t);
                    }
                }
            }
            dp[t] = norm_flux[t] + best_prev_score;
            backptr[t] = best_prev;
        }

        let tail_len = (period.ceil() as usize).min(dp.len()).max(1);
        let tail_start = dp.len() - tail_len;
        let mut cur = (tail_start..dp.len())
            .max_by(|&a, &b| dp[a].total_cmp(&dp[b]))
            .unwrap_or(dp.len() - 1);

        let mut frames = Vec::new();
        loop {
            if norm_flux[cur] > 0.05 || frames.is_empty() {
                frames.push(cur);
            }
            match backptr[cur] {
                Some(prev) => cur = prev,
                None => break,
            }
        }
        frames.reverse();
        frames
    } else {
        // Fallback adaptive peak-picking for short or non-periodic clips
        let local_radius = ((sample_rate / hop as f64) * 0.3).round().max(3.0) as usize;
        let min_gap_frames = ((sample_rate / hop as f64) * 0.22).round().max(1.0) as usize;
        let mut frames = Vec::new();
        let mut last_f: Option<usize> = None;
        for i in 0..norm_flux.len() {
            let lo = i.saturating_sub(local_radius);
            let hi = (i + local_radius + 1).min(norm_flux.len());
            let local_mean = norm_flux[lo..hi].iter().sum::<f64>() / (hi - lo).max(1) as f64;
            let is_local_max = (i == 0 || norm_flux[i] >= norm_flux[i - 1])
                && (i + 1 == norm_flux.len() || norm_flux[i] > norm_flux[i + 1]);
            if is_local_max
                && norm_flux[i] > 0.15
                && norm_flux[i] > local_mean * 1.6
                && last_f.is_none_or(|prev| i - prev >= min_gap_frames)
            {
                frames.push(i);
                last_f = Some(i);
            }
        }
        frames
    };

    let beats: Vec<f64> = beat_frames
        .iter()
        .map(|&f| round3((f * hop) as f64 / sample_rate))
        .collect();

    let downbeats = if beat_frames.len() >= 4 {
        let max_bass = bass.iter().copied().fold(1e-6_f64, f64::max);
        let best_phase = (0..4)
            .max_by(|&pa, &pb| {
                let score_phase = |phase: usize| -> f64 {
                    beat_frames
                        .iter()
                        .skip(phase)
                        .step_by(4)
                        .map(|&f| norm_flux[f] + 0.5 * (bass[f] / max_bass))
                        .sum()
                };
                score_phase(pa).total_cmp(&score_phase(pb))
            })
            .unwrap_or(0);
        beats.iter().skip(best_phase).step_by(4).copied().collect()
    } else if let Some(&first) = beats.first() {
        vec![first]
    } else {
        Vec::new()
    };

    (beats, downbeats)
}

/// Segments audio into coarse energy sections (`"low"`, `"medium"`, `"high"`).
pub fn detect_energy_sections(samples: &[f32], sample_rate: f64) -> Vec<AudioEnergySection> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Vec::new();
    }
    let duration_sec = samples.len() as f64 / sample_rate;
    if duration_sec < 0.2 {
        return Vec::new();
    }

    let win = ((sample_rate * 0.5).round() as usize).max(1);
    let mut windows: Vec<(f64, f64, f64)> = Vec::new();
    let mut start = 0usize;
    while start < samples.len() {
        let end = (start + win).min(samples.len());
        if end - start < win / 3 && !windows.is_empty() {
            // Fold short trailing tail into previous window end
            if let Some(last) = windows.last_mut() {
                last.1 = end as f64 / sample_rate;
            }
            break;
        }
        let sum_sq: f64 = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        let rms = (sum_sq / (end - start).max(1) as f64).sqrt();
        windows.push((start as f64 / sample_rate, end as f64 / sample_rate, rms));
        start = end;
    }

    if windows.is_empty() {
        return Vec::new();
    }

    let mut sorted_rms: Vec<f64> = windows.iter().map(|w| w.2).collect();
    sorted_rms.sort_by(f64::total_cmp);
    let p95_idx = ((sorted_rms.len() as f64 * 0.95).floor() as usize).min(sorted_rms.len() - 1);
    let ref_rms = sorted_rms[p95_idx].max(1e-6);

    let classify = |e: f64| -> &'static str {
        if e < 0.28 {
            "low"
        } else if e < 0.62 {
            "medium"
        } else {
            "high"
        }
    };

    let mut labeled: Vec<(f64, f64, f64, &'static str)> = windows
        .into_iter()
        .map(|(s, e, rms)| {
            let norm = (rms / ref_rms).clamp(0.0, 1.0);
            (s, e, norm, classify(norm))
        })
        .collect();

    // Smooth single-window blips when there are at least 4 windows
    if labeled.len() >= 4 {
        for i in 1..(labeled.len() - 1) {
            if labeled[i - 1].3 == labeled[i + 1].3 && labeled[i].3 != labeled[i - 1].3 {
                labeled[i].3 = labeled[i - 1].3;
            }
        }
    }

    let mut sections: Vec<AudioEnergySection> = Vec::new();
    for (s, e, energy, label) in labeled {
        if let Some(last) = sections.last_mut()
            && last.label == label
        {
            let prev_dur = last.end_sec - last.start_sec;
            let cur_dur = e - s;
            let total_dur = (prev_dur + cur_dur).max(1e-6);
            last.energy_level =
                round3((last.energy_level * prev_dur + energy * cur_dur) / total_dur);
            last.end_sec = round3(e);
        } else {
            sections.push(AudioEnergySection {
                start_sec: round3(s),
                end_sec: round3(e),
                energy_level: round3(energy),
                label: label.to_string(),
            });
        }
    }

    sections
}

/// Detects transient SFX peak onset and tail decay duration in seconds.
pub fn detect_sfx_anchors(samples: &[f32], sample_rate: f64) -> (Option<f64>, Option<f64>) {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return (None, None);
    }
    let win = ((sample_rate * 0.010).round() as usize).max(4);
    let hop = (win / 2).max(2);
    if samples.len() < win {
        return (None, None);
    }

    let num_frames = (samples.len() - win) / hop + 1;
    let mut env = Vec::with_capacity(num_frames);
    for idx in 0..num_frames {
        let start = idx * hop;
        let end = (start + win).min(samples.len());
        let sum_sq: f64 = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        env.push((sum_sq / (end - start).max(1) as f64).sqrt());
    }

    let (peak_idx, &peak_val) = env
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap_or((0, &0.0));
    if peak_val < 1e-4 {
        return (None, None);
    }

    let onset_thresh = peak_val * 0.15;
    let mut onset_idx = peak_idx;
    while onset_idx > 0 && env[onset_idx - 1] >= onset_thresh {
        onset_idx -= 1;
    }

    let decay_thresh = peak_val * 0.10;
    let quiet_run_needed = 10usize; // ~50ms below -20 dB of peak
    let mut quiet_run = 0usize;
    let mut decay_idx = env.len() - 1;
    for (idx, &val) in env.iter().enumerate().skip(peak_idx + 1) {
        if val < decay_thresh {
            quiet_run += 1;
            if quiet_run >= quiet_run_needed {
                decay_idx = idx + 1 - quiet_run_needed;
                break;
            }
        } else {
            quiet_run = 0;
        }
    }

    let onset_sec = round3((onset_idx * hop) as f64 / sample_rate);
    let peak_sec = (peak_idx * hop) as f64 / sample_rate;
    let decay_end_sec = (decay_idx * hop) as f64 / sample_rate;
    let tail_decay_sec = round3((decay_end_sec - peak_sec).max(0.0));

    (Some(onset_sec), Some(tail_decay_sec))
}

/// Runs full pure-Rust audio intelligence (waveform, spectral-flux beats, BPM, downbeats, sections, SFX).
pub fn analyze_audio_samples(
    samples: &[f32],
    sample_rate: f64,
    bucket_count: usize,
) -> AudioAnalysisResult {
    let waveform_peaks = compute_peaks_from_f32_samples(samples, bucket_count);
    let Some(curve) = compute_spectral_flux(samples, sample_rate) else {
        return AudioAnalysisResult {
            waveform_peaks,
            ..Default::default()
        };
    };

    let (bpm, bpm_confidence) = estimate_bpm_autocorrelation(&curve.flux, sample_rate, curve.hop);
    let (beats, downbeats_sec) =
        track_beats_and_downbeats_dp(&curve.flux, &curve.bass, sample_rate, curve.hop, bpm);
    let energy_sections = detect_energy_sections(samples, sample_rate);
    let (sfx_peak_onset_sec, sfx_tail_decay_sec) = detect_sfx_anchors(samples, sample_rate);

    AudioAnalysisResult {
        waveform_peaks,
        beats,
        bpm,
        bpm_confidence,
        downbeats_sec,
        energy_sections,
        sfx_peak_onset_sec,
        sfx_tail_decay_sec,
    }
}

pub fn generate_proxy_with_encoders(
    toolchain: &MediaToolchain,
    input: &Path,
    output: &Path,
    max_height: u32,
    hw_encoders: &[String],
) -> Result<(), MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let even_max_h = (max_height.max(2)) & !1;
    let scale_filter = format!("scale=-2:'trunc(min({even_max_h},ih)/2)*2'");
    let encoder = if hw_encoders.iter().any(|e| e == "h264_videotoolbox") {
        "h264_videotoolbox"
    } else if hw_encoders.iter().any(|e| e == "h264_nvenc") {
        "h264_nvenc"
    } else {
        "libx264"
    };

    let run_with_encoder = |enc: &str| -> Result<(), MediaError> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-y", "-hide_banner", "-v", "error", "-i"])
            .arg(input)
            .args(["-vf", &scale_filter, "-pix_fmt", "yuv420p", "-c:v", enc]);
        match enc {
            "libx264" => {
                cmd.args(["-preset", "veryfast", "-crf", "26"]);
            }
            "h264_nvenc" => {
                cmd.args(["-preset", "p4", "-b:v", "2500k"]);
            }
            _ => {
                cmd.args(["-b:v", "2500k"]);
            }
        }
        cmd.args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
            .arg(output);

        let out = cmd.output()?;
        if !out.status.success() {
            return Err(MediaError::ProcessFailed(
                String::from_utf8_lossy(&out.stderr).to_string(),
            ));
        }
        Ok(())
    };

    match run_with_encoder(encoder) {
        Ok(()) => Ok(()),
        Err(hw_err) if encoder != "libx264" => {
            tracing::warn!(
                encoder,
                "hardware proxy encode failed ({hw_err}); falling back to libx264"
            );
            run_with_encoder("libx264")
        }
        Err(e) => Err(e),
    }
}

const LLM_VIDEO_PROXY_VF: &str = "fps=4,scale=-2:'trunc(min(480,ih)/2)*2'";

/// Generate a compact 480p low-FPS proxy MP4 suitable for native multimodal LLM video/audio inspection.
pub fn generate_llm_video_proxy(
    toolchain: &MediaToolchain,
    input: &Path,
    output: &Path,
    max_duration_sec: f64,
) -> Result<PathBuf, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let capped_dur = if max_duration_sec.is_finite() && max_duration_sec > 0.5 {
        max_duration_sec.min(60.0)
    } else {
        30.0
    };

    let mut child = Command::new(ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-i"])
        .arg(input)
        .args([
            "-t",
            &format!("{capped_dur:.2}"),
            "-vf",
            LLM_VIDEO_PROXY_VF,
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "32",
            "-maxrate",
            "350k",
            "-bufsize",
            "700k",
            "-c:a",
            "aac",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-b:a",
            "32k",
            "-movflags",
            "+faststart",
        ])
        .arg(output)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });

    let status = child.wait()?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(MediaError::ProcessFailed(stderr));
    }

    let valid = output.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
    if !valid {
        return Err(MediaError::ProcessFailed(format!(
            "ffmpeg produced empty LLM video proxy at '{}'",
            output.display()
        )));
    }
    Ok(output.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_silencedetect_output_including_trailing_eof_and_clamps_negative() {
        let log = r#"
[silencedetect @ 0x123] silence_start: -0.020
[silencedetect @ 0x123] silence_end: 0.450 | silence_duration: 0.470
[silencedetect @ 0x123] silence_start: 1.245
[silencedetect @ 0x123] silence_end: 1.890 | silence_duration: 0.645
[silencedetect @ 0x123] silence_start: 5.100
"#;
        let spans = parse_silencedetect_stderr_with_duration(log, Some(6.0));
        assert_eq!(spans.len(), 3);
        assert!((spans[0].start_sec - 0.0).abs() < 1e-6);
        assert!((spans[0].end_sec - 0.450).abs() < 1e-3);
        assert!((spans[1].start_sec - 1.245).abs() < 1e-3);
        assert!((spans[2].start_sec - 5.100).abs() < 1e-3);
        assert!((spans[2].end_sec - 6.000).abs() < 1e-3);
    }

    #[test]
    fn parses_ebur128_integrated_lufs_and_ignores_non_finite() {
        let log = r#"
  Summary:
    Integrated loudness:
      I:         -14.2 LUFS
      Threshold: -24.5 LUFS
"#;
        let lufs = parse_ebur128_integrated_lufs(log).unwrap();
        assert!((lufs - (-14.2)).abs() < 1e-3);

        let silent_log = "  I:         -inf LUFS\n";
        assert_eq!(parse_ebur128_integrated_lufs(silent_log), None);
    }

    #[test]
    fn detects_beats_from_periodic_pulses_and_parses_scdet() {
        // Synthesize 3 seconds of 4kHz PCM with percussive impulses every 0.5s (120 BPM)
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 3];
        for beat_idx in 0..6 {
            let start = beat_idx * (sr / 2) + 200;
            for offset in 0..80 {
                if start + offset < pcm.len() {
                    pcm[start + offset] = 0.85 * (1.0 - offset as f32 / 80.0);
                }
            }
        }
        let beats = analyze_audio_samples(&pcm, sr as f64, 0).beats;
        assert!(beats.len() >= 4, "expected at least 4 beats, got {beats:?}");

        let scdet_log =
            "frame:12 pts:36000 pts_time:1.2\nlavfi.scd.time=1.200000\nlavfi.scd.time=4.750000\n";
        let cuts = parse_scdet_stderr(scdet_log);
        assert_eq!(cuts, vec![1.2, 4.75]);

        let reframe = estimate_default_reframe(Some(1920), Some(1080)).unwrap();
        assert!(reframe.width > 0.31 && reframe.width < 0.32);
        assert!(reframe.x > 0.34 && reframe.x < 0.35);
    }

    #[test]
    fn computes_waveform_peaks_proportionally_without_tail_truncation() {
        let samples = vec![0.1, -0.8, 0.2, 0.4, -0.95, 0.3];
        let peaks = compute_peaks_from_f32_samples(&samples, 3);
        assert_eq!(peaks.len(), 3);
        assert!((peaks[0] - 0.8).abs() < 1e-6);
        assert!((peaks[1] - 0.4).abs() < 1e-6);
        assert!((peaks[2] - 0.95).abs() < 1e-6);

        let mut long_samples = vec![0.1_f32; 190];
        long_samples[189] = 0.99;
        let long_peaks = compute_peaks_from_f32_samples(&long_samples, 96);
        assert_eq!(long_peaks.len(), 96);
        assert!((long_peaks[95] - 0.99).abs() < 1e-6);
    }

    #[test]
    fn analyzes_periodic_bpm_confidence_and_downbeats() {
        // 8 seconds at 4 kHz with 120 BPM impulses (every 0.5s) and accented downbeats every 2.0s
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 8];
        for beat_idx in 0..16 {
            let start = beat_idx * (sr / 2) + 200;
            let amp = if beat_idx % 4 == 0 {
                0.95_f32
            } else {
                0.55_f32
            };
            for offset in 0..120 {
                if start + offset < pcm.len() {
                    let t = offset as f32 / sr as f32;
                    let tone = (2.0 * std::f32::consts::PI * 90.0 * t).sin();
                    pcm[start + offset] = amp * (1.0 - offset as f32 / 120.0) * tone;
                }
            }
        }
        let res = analyze_audio_samples(&pcm, sr as f64, 64);
        let bpm = res.bpm.expect("expected BPM estimate");
        assert!(
            (bpm - 120.0).abs() < 4.0,
            "expected BPM near 120, got {bpm}"
        );
        let conf = res.bpm_confidence.expect("expected BPM confidence");
        assert!(conf > 0.35, "expected high BPM confidence, got {conf}");
        assert!(
            res.beats.len() >= 12,
            "expected >= 12 DP beats, got {:?}",
            res.beats
        );
        assert!(
            res.downbeats_sec.len() >= 3,
            "expected >= 3 downbeats, got {:?}",
            res.downbeats_sec
        );
    }

    #[test]
    fn detects_energy_sections_across_dynamic_levels() {
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 6];
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = i as f32 / sr as f32;
            let carrier = (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            let amp = if t < 2.0 {
                0.08
            } else if t < 4.0 {
                0.42
            } else {
                0.90
            };
            *sample = amp * carrier;
        }
        let sections = detect_energy_sections(&pcm, sr as f64);
        assert!(
            sections.len() >= 3,
            "expected at least 3 sections, got {sections:?}"
        );
        assert_eq!(sections.first().unwrap().label, "low");
        assert_eq!(sections.last().unwrap().label, "high");
        assert!(sections.last().unwrap().energy_level > sections.first().unwrap().energy_level);
    }

    #[test]
    fn detects_sfx_transient_onset_and_tail_decay() {
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 2];
        let onset_sample = sr / 2; // 0.50s
        let decay_samples = (sr as f32 * 0.45) as usize; // 0.45s tail
        for offset in 0..decay_samples {
            let idx = onset_sample + offset;
            if idx < pcm.len() {
                let env = (-6.0 * (offset as f32 / decay_samples as f32)).exp();
                let sig = (2.0 * std::f32::consts::PI * 440.0 * (offset as f32 / sr as f32)).sin();
                pcm[idx] = 0.95 * env * sig;
            }
        }
        let (onset, tail) = detect_sfx_anchors(&pcm, sr as f64);
        let onset = onset.expect("expected SFX onset");
        let tail = tail.expect("expected SFX tail decay");
        assert!(
            (onset - 0.5).abs() < 0.05,
            "expected onset near 0.5s, got {onset}"
        );
        assert!(
            tail > 0.10 && tail < 0.60,
            "expected tail decay in (0.10, 0.60)s, got {tail}"
        );
    }

    #[test]
    fn read_f32le_pcm_samples_caps_at_max_and_drains_reader() {
        struct CountingReader {
            remaining: usize,
            total_read: usize,
        }
        impl Read for CountingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.remaining == 0 {
                    return Ok(0);
                }
                let n = buf.len().min(self.remaining);
                // Fill with valid little-endian f32 0.25_f32 bytes
                let pat = 0.25_f32.to_le_bytes();
                for (i, byte) in buf[..n].iter_mut().enumerate() {
                    *byte = pat[(self.total_read + i) % 4];
                }
                self.remaining -= n;
                self.total_read += n;
                Ok(n)
            }
        }

        let extra_samples = 1_024;
        let total_bytes = (MAX_WAVEFORM_SAMPLES + extra_samples) * 4;
        let mut reader = CountingReader {
            remaining: total_bytes,
            total_read: 0,
        };
        let samples = read_f32le_pcm_samples(&mut reader).expect("read should succeed");
        assert_eq!(samples.len(), MAX_WAVEFORM_SAMPLES);
        assert_eq!(
            reader.remaining, 0,
            "reader must be drained to EOF even after hitting MAX_WAVEFORM_SAMPLES"
        );
        assert_eq!(reader.total_read, total_bytes);
    }

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "solaris_analyze_{tag}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn generate_test_av_fixture(ffmpeg: &Path, out_path: &Path) {
        // 6-second video with 2 sharp scene cuts (2s red -> 2s blue -> 2s green)
        // and stereo audio with tone, a 1.0s silence gap at 2.5s..3.5s, and tone.
        let filter = concat!(
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v];",
            "[3:a][4:a][5:a]concat=n=3:v=0:a=1[a]"
        );
        let out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x180:r=24:d=2",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x180:r=24:d=2",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=320x180:r=24:d=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2.5",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=48000:cl=mono:d=1.0",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:sample_rate=48000:duration=2.5",
                "-filter_complex",
                filter,
                "-map",
                "[v]",
                "-map",
                "[a]",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-ac",
                "2",
                "-b:a",
                "128k",
            ])
            .arg(out_path)
            .output()
            .expect("spawn ffmpeg to generate fixture");
        assert!(
            out.status.success(),
            "failed generating test fixture: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn probe_and_analyze_fast_extracts_fixture_outputs() {
        let toolchain = MediaToolchain::from_env();
        let (Some(ffmpeg), Some(_ffprobe)) = (&toolchain.ffmpeg_path, &toolchain.ffprobe_path)
        else {
            return;
        };

        let dir = make_temp_test_dir("fixture_outputs");
        let clip = dir.join("fixture.mp4");
        generate_test_av_fixture(ffmpeg, &clip);

        let manifest = probe_and_analyze_fast(&toolchain, &clip, MediaKind::Video);
        assert!(
            manifest.analyzed,
            "probe_and_analyze_fast failed: {:?}",
            manifest.analysis_error
        );
        assert!(manifest.has_audio);
        assert!(
            (manifest.duration_sec - 6.0).abs() < 0.25,
            "expected ~6.0s duration, got {}",
            manifest.duration_sec
        );

        assert_eq!(manifest.waveform_peaks.len(), 96);
        assert!(
            manifest
                .waveform_peaks
                .iter()
                .all(|p| p.is_finite() && (0.0..=1.0).contains(p)),
            "expected all waveform peaks to be finite in [0.0, 1.0]"
        );
        let max_peak = manifest
            .waveform_peaks
            .iter()
            .copied()
            .fold(0.0_f32, f32::max);
        assert!(
            max_peak > 0.05,
            "expected non-zero waveform peak amplitude, got {max_peak}"
        );

        assert!(
            !manifest.silences.is_empty(),
            "expected silence gap around 2.5s..3.5s"
        );
        assert!(
            manifest
                .silences
                .iter()
                .any(|s| (s.start_sec - 2.5).abs() < 0.25 && (s.end_sec - 3.5).abs() < 0.25),
            "expected silence span near 2.5s..3.5s, got {:?}",
            manifest.silences
        );

        let actual_lufs = manifest.integrated_lufs.expect("expected integrated LUFS");
        assert!(
            actual_lufs.is_finite() && actual_lufs > -40.0 && actual_lufs < 0.0,
            "expected finite integrated LUFS in (-40.0, 0.0), got {actual_lufs}"
        );

        assert!(
            manifest.scene_cuts.len() >= 2,
            "expected at least 2 scene cuts, got {:?}",
            manifest.scene_cuts
        );
        assert!(
            manifest.scene_cuts.iter().any(|&t| (t - 2.0).abs() < 0.25),
            "expected scene cut near 2.0s, got {:?}",
            manifest.scene_cuts
        );
        assert!(
            manifest.scene_cuts.iter().any(|&t| (t - 4.0).abs() < 0.25),
            "expected scene cut near 4.0s, got {:?}",
            manifest.scene_cuts
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn probe_and_analyze_fast_limits_ffmpeg_process_count() {
        use std::os::unix::fs::PermissionsExt;

        let toolchain = MediaToolchain::from_env();
        let (Some(real_ffmpeg), Some(ffprobe)) = (&toolchain.ffmpeg_path, &toolchain.ffprobe_path)
        else {
            return;
        };

        let dir = make_temp_test_dir("proc_count");
        let av_clip = dir.join("av.mp4");
        let audio_clip = dir.join("audio.m4a");
        let mute_clip = dir.join("mute.mp4");

        generate_test_av_fixture(real_ffmpeg, &av_clip);

        // Generate audio-only fixture
        let a_out = Command::new(real_ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=3",
                "-c:a",
                "aac",
                "-b:a",
                "96k",
            ])
            .arg(&audio_clip)
            .output()
            .expect("spawn ffmpeg for audio fixture");
        assert!(a_out.status.success());

        // Generate mute video fixture
        let m_out = Command::new(real_ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x180:r=24:d=2",
                "-an",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&mute_clip)
            .output()
            .expect("spawn ffmpeg for mute fixture");
        assert!(m_out.status.success());

        let make_wrapped_toolchain = |log_path: &Path| -> MediaToolchain {
            let wrapper = log_path.with_extension("sh");
            let script = format!(
                "#!/bin/sh\necho \"$*\" >> \"{}\"\nexec \"{}\" \"$@\"\n",
                log_path.display(),
                real_ffmpeg.display()
            );
            std::fs::write(&wrapper, script).expect("write wrapper");
            let mut perms = std::fs::metadata(&wrapper).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&wrapper, perms).expect("chmod wrapper");
            MediaToolchain::with_paths(Some(wrapper), Some(ffprobe.clone()))
        };

        // 1. Video with audio: at most 2 FFmpeg processes (1 combined audio + 1 scene detect)
        let av_log = dir.join("av.log");
        let av_tc = make_wrapped_toolchain(&av_log);
        let av_manifest = probe_and_analyze_fast(&av_tc, &av_clip, MediaKind::Video);
        assert!(av_manifest.analyzed);
        let av_calls: Vec<String> = std::fs::read_to_string(&av_log)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            av_calls.len(),
            2,
            "expected exactly 2 ffmpeg calls for video+audio, got {}: {av_calls:?}",
            av_calls.len()
        );
        assert!(
            av_calls.iter().any(|c| c.contains("asplit=2")),
            "expected one combined asplit=2 audio call: {av_calls:?}"
        );
        assert!(
            av_calls.iter().any(|c| c.contains("scdet=")),
            "expected one video scene-detect call: {av_calls:?}"
        );

        // 2. Audio-only: exactly 1 FFmpeg process
        let audio_log = dir.join("audio.log");
        let audio_tc = make_wrapped_toolchain(&audio_log);
        let audio_manifest = probe_and_analyze_fast(&audio_tc, &audio_clip, MediaKind::Audio);
        assert!(audio_manifest.analyzed);
        let audio_calls: Vec<String> = std::fs::read_to_string(&audio_log)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            audio_calls.len(),
            1,
            "expected exactly 1 ffmpeg call for audio-only, got {}: {audio_calls:?}",
            audio_calls.len()
        );

        // 3. Mute video: exactly 1 FFmpeg process (scene detection only, no audio pass)
        let mute_log = dir.join("mute.log");
        let mute_tc = make_wrapped_toolchain(&mute_log);
        let mute_manifest = probe_and_analyze_fast(&mute_tc, &mute_clip, MediaKind::Video);
        assert!(mute_manifest.analyzed);
        assert!(!mute_manifest.has_audio);
        let mute_calls: Vec<String> = std::fs::read_to_string(&mute_log)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        assert_eq!(
            mute_calls.len(),
            1,
            "expected exactly 1 ffmpeg call for mute video, got {}: {mute_calls:?}",
            mute_calls.len()
        );
        assert!(mute_calls[0].contains("scdet="));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn analyze_audio_combined_caps_pcm_and_measures_full_duration_past_30_min() {
        let toolchain = MediaToolchain::from_env();
        let Some(ffmpeg) = &toolchain.ffmpeg_path else {
            return;
        };

        let dir = make_temp_test_dir("long_30min");
        let long_wav = dir.join("long_1810s.wav");

        // 1810s (> 30 min): 1802s tone + 5s silence (past the 1800s PCM cap) + 3s tone
        let out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=8000:duration=1802",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=r=8000:cl=mono:d=5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=8000:duration=3",
                "-filter_complex",
                "[0:a][1:a][2:a]concat=n=3:v=0:a=1[out]",
                "-map",
                "[out]",
                "-c:a",
                "pcm_s16le",
            ])
            .arg(&long_wav)
            .output()
            .expect("spawn ffmpeg for 1810s wav");
        assert!(
            out.status.success(),
            "failed generating 1810s wav: {}",
            String::from_utf8_lossy(&out.stderr)
        );

        let res = analyze_audio_combined(&toolchain, &long_wav, 96, -35.0, 0.25, Some(1810.0))
            .expect("analyze_audio_combined should succeed without stalling on >30m file");

        assert_eq!(res.intelligence.waveform_peaks.len(), 96);
        assert!(
            res.integrated_lufs.is_some_and(f64::is_finite),
            "expected finite integrated LUFS, got {:?}",
            res.integrated_lufs
        );
        assert!(
            res.silences
                .iter()
                .any(|s| s.start_sec >= 1801.0 && s.end_sec >= 1806.0),
            "expected silence after 1800s to be detected by null branch, got {:?}",
            res.silences
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn llm_video_proxy_vf_decimates_fps_before_scaling() {
        let fps_idx = LLM_VIDEO_PROXY_VF
            .find("fps=4")
            .expect("LLM_VIDEO_PROXY_VF should contain fps=4");
        let scale_idx = LLM_VIDEO_PROXY_VF
            .find("scale=")
            .expect("LLM_VIDEO_PROXY_VF should contain scale=");
        assert!(
            fps_idx < scale_idx,
            "expected fps=4 before scale= in LLM_VIDEO_PROXY_VF, got: {LLM_VIDEO_PROXY_VF}"
        );
    }

    #[test]
    fn generate_llm_video_proxy_outputs_4fps_480p_capped_even_mp4() {
        let toolchain = MediaToolchain::from_env();
        let (Some(ffmpeg), Some(ffprobe)) = (&toolchain.ffmpeg_path, &toolchain.ffprobe_path)
        else {
            return;
        };

        let dir = make_temp_test_dir("llm_video_proxy");
        let input = dir.join("input_720p30.mp4");
        let output = dir.join("proxy.mp4");

        let gen_out = Command::new(ffmpeg)
            .args([
                "-y",
                "-hide_banner",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=30:duration=2",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:sample_rate=48000:duration=2",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-ac",
                "2",
                "-b:a",
                "96k",
            ])
            .arg(&input)
            .output()
            .expect("spawn ffmpeg to generate 720p30 fixture");
        assert!(
            gen_out.status.success(),
            "failed generating fixture: {}",
            String::from_utf8_lossy(&gen_out.stderr)
        );

        let proxy_path = generate_llm_video_proxy(&toolchain, &input, &output, 45.0)
            .expect("generate_llm_video_proxy should succeed");
        assert_eq!(proxy_path, output);

        let bytes = std::fs::read(&proxy_path).expect("read proxy output");
        assert!(!bytes.is_empty(), "expected non-empty proxy MP4 bytes");

        let probe_out = Command::new(ffprobe)
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,width,height,r_frame_rate,avg_frame_rate,pix_fmt,channels,sample_rate",
                "-of",
                "json",
            ])
            .arg(&proxy_path)
            .output()
            .expect("spawn ffprobe on proxy output");
        assert!(
            probe_out.status.success(),
            "ffprobe failed: {}",
            String::from_utf8_lossy(&probe_out.stderr)
        );

        let parsed: serde_json::Value =
            serde_json::from_slice(&probe_out.stdout).expect("parse ffprobe json");
        let streams = parsed["streams"].as_array().expect("streams array");

        let video = streams
            .iter()
            .find(|s| s["codec_type"] == "video")
            .expect("video stream");
        let width = video["width"].as_u64().expect("video width");
        let height = video["height"].as_u64().expect("video height");
        assert!(width > 0 && width.is_multiple_of(2), "even width: {width}");
        assert!(
            height > 0 && height <= 480 && height.is_multiple_of(2),
            "even 480p-capped height: {height}"
        );
        assert_eq!(video["r_frame_rate"].as_str(), Some("4/1"));
        assert_eq!(video["avg_frame_rate"].as_str(), Some("4/1"));
        assert_eq!(video["pix_fmt"].as_str(), Some("yuv420p"));

        let audio = streams
            .iter()
            .find(|s| s["codec_type"] == "audio")
            .expect("audio stream");
        assert_eq!(audio["codec_name"].as_str(), Some("aac"));
        assert_eq!(audio["channels"].as_u64(), Some(1));
        assert_eq!(audio["sample_rate"].as_str(), Some("16000"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
