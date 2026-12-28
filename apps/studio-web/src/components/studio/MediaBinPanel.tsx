import { memo, useRef, useState } from "react";
import {
  Captions,
  Film,
  Image as ImageIcon,
  LoaderCircle,
  Mic,
  Music,
  Plus,
  Sparkles,
  Trash2,
  Upload,
} from "lucide-react";
import type { CaptionPreset, MediaAsset, Track } from "@solaris/engine-client";
import {
  DEFAULT_TARGET_TRACKS,
  getMediaTargetGroup,
  resolveTargetTrackForMedia,
  type AudioTargetTrack,
  type TargetMediaGroup,
  type TargetTrackState,
  type VideoTargetTrack,
} from "../../lib/targetTracks";
import {
  formatMediaCaptionsAriaLabel,
  formatMediaInspectAriaLabel,
  formatMediaTimelineAriaLabel,
  formatMediaTranscribeAriaLabel,
} from "../../lib/studioAccessibility";
import { formatCompactDuration } from "../../lib/timelineFormat";
import { useRemovalFocusHandoff } from "../../lib/useRemovalFocusHandoff";
import { CompactIconButton } from "../ui/CompactIconButton";
import { FluidBar } from "../ui/FluidBar";
import { SolarButton } from "../ui/SolarButton";
import { TargetTrackSelect } from "./TargetTrackSelect";

export interface MediaBinPanelProps {
  mediaPool: MediaAsset[];
  tracks?: Track[];
  targetTracks?: TargetTrackState;
  onTargetTrackChange?: (
    group: TargetMediaGroup,
    value: VideoTargetTrack | AudioTargetTrack,
  ) => void;
  selectedMediaId: string | null;
  importing: boolean;
  transcribingIds: ReadonlySet<string>;
  generatingCaptions: boolean;
  onImportFiles: (files: File[]) => Promise<void>;
  onSelectMedia: (mediaId: string) => void;
  onPreviewInSource: (mediaId: string) => void;
  onAddToTimeline: (media: MediaAsset, targetTrackId?: string) => Promise<void>;
  onUpdateRole: (mediaId: string, roleHint: string) => Promise<void>;
  onTranscribe: (mediaId: string) => Promise<void>;
  onAutoCaptions: (media: MediaAsset) => Promise<void>;
  onDeleteMedia: (mediaId: string) => Promise<boolean | void>;
  captionPreset?: CaptionPreset;
}

const ROLE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "a_roll", label: "A-Roll" },
  { value: "b_roll", label: "B-Roll" },
  { value: "voice", label: "Voice" },
  { value: "music", label: "Music" },
  { value: "sfx", label: "SFX" },
];

function KindIcon({ kind, roleHint }: { kind: MediaAsset["kind"]; roleHint: string }) {
  if (kind === "image") return <ImageIcon className="h-3.5 w-3.5 text-track-v2" />;
  if (kind === "audio") {
    return roleHint === "voice" || roleHint === "voiceover" ? (
      <Mic className="h-3.5 w-3.5 text-track-a1" />
    ) : (
      <Music className="h-3.5 w-3.5 text-track-a2" />
    );
  }
  return <Film className="h-3.5 w-3.5 text-track-v1" />;
}

export const MediaBinPanel = memo(function MediaBinPanel({
  mediaPool,
  tracks,
  targetTracks = DEFAULT_TARGET_TRACKS,
  onTargetTrackChange,
  selectedMediaId,
  importing,
  transcribingIds,
  generatingCaptions,
  onImportFiles,
  onSelectMedia,
  onPreviewInSource,
  onAddToTimeline,
  onUpdateRole,
  onTranscribe,
  onAutoCaptions,
  onDeleteMedia,
}: MediaBinPanelProps) {
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const importButtonRef = useRef<HTMLButtonElement | null>(null);
  const emptyStateButtonRef = useRef<HTMLButtonElement | null>(null);
  const removeButtonRefs = useRef<Map<string, HTMLButtonElement>>(new Map());
  const { scheduleFocusHandoff } = useRemovalFocusHandoff();
  const [dragActive, setDragActive] = useState(false);

  const selectedMedia = mediaPool.find((m) => m.id === selectedMediaId) ?? null;
  const activeMediaGroup: TargetMediaGroup =
    getMediaTargetGroup(selectedMedia?.kind) ?? "video";

  const handleDeleteClick = async (
    mediaId: string,
    index: number,
    triggerEl: HTMLButtonElement,
  ) => {
    const nextMediaId = mediaPool[index + 1]?.id ?? null;
    const prevMediaId = mediaPool[index - 1]?.id ?? null;
    const deleted = await onDeleteMedia(mediaId);
    if (deleted === false) return;
    scheduleFocusHandoff(
      [
        nextMediaId ? () => removeButtonRefs.current.get(nextMediaId) : null,
        prevMediaId ? () => removeButtonRefs.current.get(prevMediaId) : null,
        () => emptyStateButtonRef.current,
        () => importButtonRef.current,
      ],
      { removedControl: triggerEl },
    );
  };

  const handleFiles = (list: FileList | null) => {
    if (!list || list.length === 0) return;
    void onImportFiles(Array.from(list));
  };

  return (
    <div
      className="flex min-h-0 flex-1 flex-col"
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes("Files")) {
          e.preventDefault();
          setDragActive(true);
        }
      }}
      onDragLeave={() => setDragActive(false)}
      onDrop={(e) => {
        setDragActive(false);
        if (e.dataTransfer.files.length > 0) {
          e.preventDefault();
          handleFiles(e.dataTransfer.files);
        }
      }}
    >
      <input
        ref={fileInputRef}
        type="file"
        multiple
        accept="video/*,image/*,audio/*,.pdf,.md,.txt"
        className="hidden"
        onChange={(e) => {
          handleFiles(e.target.files);
          e.currentTarget.value = "";
        }}
      />

      <FluidBar
        size="panel"
        className="gap-y-1.5 border-b border-areia/[0.08] px-3 py-2"
      >
        <h3 className="text-2xs font-semibold uppercase tracking-[0.14em] text-areia/60">
          Project Media ({mediaPool.length})
        </h3>
        <button
          ref={importButtonRef}
          type="button"
          disabled={importing}
          onClick={() => fileInputRef.current?.click()}
          className="solaris-focus-ring inline-flex min-h-7 max-w-full items-center justify-center gap-1.5 rounded-lg border border-border-accent-orange bg-laranja-criacao/15 px-2.5 py-1 text-2xs font-semibold text-areia transition-colors hover:border-laranja-criacao hover:bg-laranja-criacao/25 disabled:opacity-45 motion-reduce:transition-none"
        >
          {importing ? (
            <LoaderCircle className="h-3 w-3 shrink-0 animate-spin motion-reduce:animate-none" />
          ) : (
            <Upload className="h-3 w-3 shrink-0 text-amarelo-ideias" />
          )}
          <span>Import Media</span>
        </button>
      </FluidBar>

      {tracks && onTargetTrackChange && (
        <FluidBar
          size="panel"
          className="gap-y-1.5 border-b border-areia/[0.08] px-3 py-1.5"
        >
          <span className="text-2xs font-medium text-areia/65">Route to</span>
          <TargetTrackSelect
            tracks={tracks}
            group={activeMediaGroup}
            targetTracks={targetTracks}
            onTargetTrackChange={onTargetTrackChange}
          />
        </FluidBar>
      )}

      <div
        className={`flex-1 space-y-2 overflow-y-auto p-3 transition-colors motion-reduce:transition-none ${
          dragActive ? "bg-laranja-criacao/10" : ""
        }`}
      >
        {mediaPool.length === 0 ? (
          <SolarButton
            ref={emptyStateButtonRef}
            variant="dashed"
            onClick={() => fileInputRef.current?.click()}
            className="flex w-full flex-col items-center justify-center gap-2 rounded-xl bg-void/45 px-4 py-8 text-center hover:border-laranja-criacao/45 hover:bg-accent"
          >
            <Upload className="h-5 w-5 text-amarelo-ideias" />
            <p className="text-xs font-medium text-areia">Drop video, audio, or images here</p>
            <p className="text-2xs text-areia/50">
              Drag media onto any timeline track or transcribe with Whisper for synced captions
            </p>
          </SolarButton>
        ) : (
          mediaPool.map((media, mediaIndex) => {
            const isSelected = selectedMediaId === media.id;
            const intel = media.intelligence;
            const hasSpeechCapable =
              media.kind === "audio" || (media.kind === "video" && intel.has_audio !== false);
            const isTranscribing = transcribingIds.has(media.id);
            const dims =
              intel.width && intel.height ? `${intel.width}×${intel.height}` : null;
            const fpsLabel = intel.fps ? `${Math.round(intel.fps)}fps` : null;
            const durLabel =
              intel.duration_sec > 0 ? formatCompactDuration(intel.duration_sec) : null;

            return (
              <div
                key={media.id}
                draggable
                onDragStart={(e) => {
                  e.dataTransfer.effectAllowed = "copy";
                  e.dataTransfer.setData("application/x-solaris-media-id", media.id);
                }}
                onClick={() => onSelectMedia(media.id)}
                className={`group rounded-xl border p-2.5 transition-colors motion-reduce:transition-none ${
                  isSelected
                    ? "border-amarelo-ideias/55 bg-carbono/95"
                    : "border-areia/[0.09] bg-void/65 hover:border-areia/20 hover:bg-carbono/70"
                }`}
              >
                <div className="flex items-center justify-between gap-2">
                  <button
                    type="button"
                    aria-pressed={isSelected}
                    onClick={(e) => {
                      e.stopPropagation();
                      onSelectMedia(media.id);
                    }}
                    className="flex min-w-0 flex-1 items-center gap-2 rounded-lg text-left focus-visible:outline-2 focus-visible:outline-laranja-criacao"
                  >
                    <span className="grid h-7 w-7 shrink-0 place-items-center rounded-lg border border-areia/10 bg-carbono">
                      <KindIcon kind={media.kind} roleHint={media.role_hint} />
                    </span>
                    <span className="min-w-0 flex-1 truncate text-caption font-semibold text-areia">
                      {media.name}
                    </span>
                  </button>

                  <CompactIconButton
                    ref={(el) => {
                      if (el) {
                        removeButtonRefs.current.set(media.id, el);
                      } else {
                        removeButtonRefs.current.delete(media.id);
                      }
                    }}
                    onClick={(e) => {
                      e.stopPropagation();
                      void handleDeleteClick(media.id, mediaIndex, e.currentTarget);
                    }}
                    aria-label={`Remove ${media.name} from project`}
                    title="Remove media from project"
                    className="shrink-0 rounded-md text-icon-muted hover:bg-vermelho-foco/20 hover:text-areia focus-visible:outline-2 focus-visible:outline-laranja-criacao"
                  >
                    <Trash2 className="h-3.5 w-3.5" aria-hidden="true" />
                  </CompactIconButton>
                </div>

                {(dims || fpsLabel || durLabel || !intel.analyzed || intel.is_log_footage) && (
                  <div className="mt-1.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-2xs tabular-nums text-areia/55">
                    {dims && <span>{dims}</span>}
                    {fpsLabel && <span>· {fpsLabel}</span>}
                    {durLabel && <span>· {durLabel}</span>}
                    {!intel.analyzed && (
                      <span className="text-amarelo-ideias">Analyzing…</span>
                    )}
                    {intel.is_log_footage && (
                      <span className="rounded bg-amarelo-ideias/15 px-1 text-3xs font-semibold text-amarelo-ideias">
                        LOG
                      </span>
                    )}
                  </div>
                )}

                <div className="mt-2 flex flex-wrap items-center gap-1.5">
                  <select
                    aria-label={`Role for ${media.name}`}
                    value={media.role_hint}
                    onClick={(e) => e.stopPropagation()}
                    onChange={(e) => void onUpdateRole(media.id, e.target.value)}
                    className="solaris-focus-ring min-h-6 rounded-md border border-border-control bg-carbono px-1.5 py-0.5 text-2xs text-areia/85"
                  >
                    {ROLE_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>

                  {media.kind !== "document" && (
                    <SolarButton
                      aria-label={formatMediaInspectAriaLabel(media.name)}
                      onClick={(e) => {
                        e.stopPropagation();
                        onPreviewInSource(media.id);
                      }}
                      title="Inspect clip & IN/OUT trim"
                      className="min-h-6 rounded-md bg-void/70 px-2 py-0.5 text-2xs font-medium text-areia/80 hover:bg-accent hover:text-areia"
                    >
                      Inspect
                    </SolarButton>
                  )}

                  <SolarButton
                    aria-label={formatMediaTimelineAriaLabel(media.name)}
                    onClick={(e) => {
                      e.stopPropagation();
                      const resolvedTrackId = tracks
                        ? resolveTargetTrackForMedia(media, targetTracks, tracks).trackId ??
                          undefined
                        : undefined;
                      void onAddToTimeline(media, resolvedTrackId);
                    }}
                    className="inline-flex min-h-6 items-center gap-1 rounded-md bg-carbono px-2 py-0.5 text-2xs font-medium text-areia hover:border-laranja-criacao/50 hover:bg-accent"
                  >
                    <Plus className="h-3 w-3 text-amarelo-ideias" />
                    <span>Timeline</span>
                  </SolarButton>

                  {hasSpeechCapable && (
                    <>
                      <SolarButton
                        disabled={isTranscribing}
                        aria-label={formatMediaTranscribeAriaLabel(
                          intel.transcript.length,
                          media.name,
                        )}
                        onClick={(e) => {
                          e.stopPropagation();
                          void onTranscribe(media.id);
                        }}
                        title="Run Whisper / STT transcription"
                        className="inline-flex min-h-6 items-center gap-1 rounded-md bg-void/70 px-2 py-0.5 text-2xs font-medium text-areia/80 hover:bg-accent hover:text-areia disabled:opacity-45"
                      >
                        {isTranscribing ? (
                          <LoaderCircle className="h-3 w-3 animate-spin motion-reduce:animate-none" />
                        ) : (
                          <Sparkles className="h-3 w-3 text-amarelo-ideias" />
                        )}
                        <span>
                          {intel.transcript.length > 0
                            ? `${intel.transcript.length}w`
                            : "Transcribe"}
                        </span>
                      </SolarButton>

                      <button
                        type="button"
                        disabled={isTranscribing || generatingCaptions}
                        aria-label={formatMediaCaptionsAriaLabel(media.name)}
                        onClick={(e) => {
                          e.stopPropagation();
                          void onAutoCaptions(media);
                        }}
                        title="Transcribe if needed and place word-synced captions on T1"
                        className="inline-flex min-h-6 items-center gap-1 rounded-md border border-border-track-t1 bg-track-t1/15 px-2 py-0.5 text-2xs font-medium text-areia transition-colors hover:border-track-t1 hover:bg-track-t1/25 disabled:opacity-45 motion-reduce:transition-none"
                      >
                        <Captions className="h-3 w-3 text-amarelo-ideias" />
                        <span>Captions</span>
                      </button>
                    </>
                  )}
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
});
