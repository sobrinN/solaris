import type { Clip, MediaAsset, Track } from "@solaris/engine-client";
import { computeClipSourceTiming } from "./clipSpeed.ts";

export interface AudioBusSource {
  clip: Clip;
  bus: "voice" | "music";
  streamUrl: string;
}

export interface LiveAudioLevels {
  voicePct: number;
  musicPct: number;
  momentaryLufs: number | null;
}

export interface AudioTrackAudibility {
  anySolo: boolean;
  a1: Track | undefined;
  v1: Track | undefined;
  v2: Track | undefined;
  a2: Track | undefined;
  isAudible: (track: Track | undefined) => boolean;
}

export function computeAudioTrackSoloState(
  tracks: readonly Track[],
): AudioTrackAudibility {
  const a1 = tracks.find((t) => t.id === "a1");
  const v1 = tracks.find((t) => t.id === "v1");
  const v2 = tracks.find((t) => t.id === "v2");
  const a2 = tracks.find((t) => t.id === "a2");
  const anySolo = [a1, v1, v2, a2].some((t) => Boolean(t?.solo));
  return {
    anySolo,
    a1,
    v1,
    v2,
    a2,
    isAudible: (t: Track | undefined) => Boolean(t && !t.muted && (!anySolo || t.solo)),
  };
}

export interface IndexedAudioTrack {
  readonly clips: readonly Clip[];
  readonly starts: Float64Array;
  readonly ends: Float64Array;
  readonly prefixMaxEnd: Float64Array;
}

export interface AudioTrackIndex {
  readonly a1: IndexedAudioTrack | null;
  readonly v1: IndexedAudioTrack | null;
  readonly v2: IndexedAudioTrack | null;
  readonly a2: IndexedAudioTrack | null;
  readonly v1Solo: boolean;
  readonly timelineClipIds: ReadonlySet<string>;
}

function buildIndexedAudioTrack(track: Track | undefined): IndexedAudioTrack | null {
  if (!track || track.clips.length === 0) return null;
  const entries: { clip: Clip; order: number }[] = [];
  for (let i = 0; i < track.clips.length; i += 1) {
    const clip = track.clips[i];
    if (clip.audio.gain_db > -80 && clip.duration_sec > 0) {
      entries.push({ clip, order: i });
    }
  }
  if (entries.length === 0) return null;

  entries.sort(
    (a, b) => a.clip.start_sec - b.clip.start_sec || a.order - b.order,
  );

  const count = entries.length;
  const clips: Clip[] = new Array(count);
  const starts = new Float64Array(count);
  const ends = new Float64Array(count);
  const prefixMaxEnd = new Float64Array(count);

  let maxEnd = -Infinity;
  for (let i = 0; i < count; i += 1) {
    const clip = entries[i].clip;
    const start = clip.start_sec;
    const end = start + clip.duration_sec;
    clips[i] = clip;
    starts[i] = start;
    ends[i] = end;
    if (end > maxEnd) maxEnd = end;
    prefixMaxEnd[i] = maxEnd;
  }

  return { clips, starts, ends, prefixMaxEnd };
}

function collectActiveClipsAt(
  track: IndexedAudioTrack | null,
  playheadSec: number,
  out: Clip[],
): void {
  out.length = 0;
  if (!track) return;
  const starts = track.starts;
  let lo = 0;
  let hi = starts.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (starts[mid] <= playheadSec) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  const right = lo - 1;
  if (right < 0) return;

  const prefixMaxEnd = track.prefixMaxEnd;
  const ends = track.ends;
  const clips = track.clips;
  for (let i = right; i >= 0; i -= 1) {
    if (prefixMaxEnd[i] <= playheadSec) break;
    if (playheadSec < ends[i]) {
      out.push(clips[i]);
    }
  }
  if (out.length > 1) {
    out.reverse();
  }
}

export function compileAudioTrackIndex(tracks: readonly Track[]): AudioTrackIndex {
  const { a1, v1, v2, a2, isAudible } = computeAudioTrackSoloState(tracks);
  const timelineClipIds = new Set<string>();
  const audioTracks = [a1, a2, v1, v2];
  for (let tIdx = 0; tIdx < audioTracks.length; tIdx += 1) {
    const t = audioTracks[tIdx];
    if (!t) continue;
    for (let cIdx = 0; cIdx < t.clips.length; cIdx += 1) {
      timelineClipIds.add(t.clips[cIdx].id);
    }
  }

  return {
    a1: isAudible(a1) ? buildIndexedAudioTrack(a1) : null,
    v1: isAudible(v1) ? buildIndexedAudioTrack(v1) : null,
    v2: isAudible(v2) ? buildIndexedAudioTrack(v2) : null,
    a2: isAudible(a2) ? buildIndexedAudioTrack(a2) : null,
    v1Solo: Boolean(v1?.solo),
    timelineClipIds,
  };
}

export const DEFAULT_MAX_AUDIO_SLOTS = 16;
const SILENCE_GRACE_WINDOW_MS = 100;

export interface SolarisAudioEngineOptions {
  maxSlots?: number;
}

interface ClipAudioSlot {
  clipId: string;
  bus: "voice" | "music";
  url: string;
  el: HTMLAudioElement;
  sourceNode: MediaElementAudioSourceNode;
  gainNode: GainNode;
  pendingSeekSec: number | null;
  onLoadedMetadata: () => void;
  isSilenced: boolean;
  silencedAtMs: number | null;
  lastLinearGain: number;
}

function dbToLinear(db: number): number {
  if (!Number.isFinite(db) || db <= -80) return 0;
  return Math.min(4.0, Math.pow(10, db / 20));
}

function computeClipEnvelopeGain(clip: Clip, playheadSec: number): number {
  const localT = playheadSec - clip.start_sec;
  const dur = Math.max(0.05, clip.duration_sec);
  let env = 1.0;
  const fadeIn = Math.max(0, clip.audio.fade_in_sec);
  const fadeOut = Math.max(0, clip.audio.fade_out_sec);
  if (fadeIn > 0.001 && localT < fadeIn) {
    env *= Math.max(0, Math.min(1, localT / fadeIn));
  }
  const remain = dur - localT;
  if (fadeOut > 0.001 && remain < fadeOut) {
    env *= Math.max(0, Math.min(1, remain / fadeOut));
  }
  return env;
}

/**
 * Playhead-synchronized Web Audio API playback & live metering engine.
 * Routes active A1 (Voice), V1 (A-Roll audio when unmuted & no explicit voice override),
 * and A2 (Music with live voice-driven sidechain ducking) through AnalyserNodes.
 */
export class SolarisAudioEngine {
  private ctx: AudioContext | null = null;
  private voiceBus: GainNode | null = null;
  private musicBus: GainNode | null = null;
  private voiceAnalyser: AnalyserNode | null = null;
  private musicAnalyser: AnalyserNode | null = null;
  private voiceBuf: Float32Array<ArrayBuffer> | null = null;
  private musicBuf: Float32Array<ArrayBuffer> | null = null;
  private readonly slots = new Map<string, ClipAudioSlot>();
  private readonly activeSlotIds = new Set<string>();
  private readonly nextActiveSlotIds = new Set<string>();
  private readonly activeSourcesBuf: AudioBusSource[] = [];
  private readonly activeClipsBuf: Clip[] = [];
  private lastTracksRef: readonly Track[] | null = null;
  private cachedAudioIndex: AudioTrackIndex | null = null;
  private lastMediaPoolRef: readonly MediaAsset[] | null = null;
  private cachedMediaById: ReadonlyMap<string, MediaAsset> = new Map();
  private readonly maxSlots: number;
  private disposed = false;

  constructor(options: SolarisAudioEngineOptions = {}) {
    const raw = options.maxSlots;
    if (raw === undefined || Number.isNaN(raw)) {
      this.maxSlots = DEFAULT_MAX_AUDIO_SLOTS;
    } else if (raw === Number.POSITIVE_INFINITY) {
      this.maxSlots = Number.POSITIVE_INFINITY;
    } else {
      this.maxSlots = Math.max(1, Math.floor(raw));
    }
  }

  public getSlotCount(): number {
    return this.slots.size;
  }

  private getClockMs(currentAudioTime: number): number {
    if (this.ctx && Number.isFinite(currentAudioTime)) {
      return currentAudioTime * 1000;
    }
    return Date.now();
  }

  private touchSlot(clipId: string, slot: ClipAudioSlot): void {
    this.slots.delete(clipId);
    this.slots.set(clipId, slot);
  }

  private ensureContext(): boolean {
    if (this.disposed || typeof window === "undefined") return false;
    if (this.ctx) {
      if (this.ctx.state === "suspended") {
        void this.ctx.resume().catch(() => {});
      }
      return true;
    }
    const Ctor = window.AudioContext;
    if (!Ctor) return false;

    try {
      const ctx = new Ctor();
      const voiceBus = ctx.createGain();
      const musicBus = ctx.createGain();
      const voiceAnalyser = ctx.createAnalyser();
      const musicAnalyser = ctx.createAnalyser();
      voiceAnalyser.fftSize = 512;
      musicAnalyser.fftSize = 512;

      voiceBus.connect(voiceAnalyser);
      voiceAnalyser.connect(ctx.destination);

      musicBus.connect(musicAnalyser);
      musicAnalyser.connect(ctx.destination);

      this.ctx = ctx;
      this.voiceBus = voiceBus;
      this.musicBus = musicBus;
      this.voiceAnalyser = voiceAnalyser;
      this.musicAnalyser = musicAnalyser;
      this.voiceBuf = new Float32Array(voiceAnalyser.fftSize);
      this.musicBuf = new Float32Array(musicAnalyser.fftSize);
      return true;
    } catch {
      return false;
    }
  }

  public unlock(): void {
    if (!this.ensureContext() || !this.ctx) return;
    if (this.ctx.state === "suspended") {
      void this.ctx.resume().catch(() => {});
    }
  }

  private getOrCreateSlot(item: AudioBusSource): ClipAudioSlot | null {
    if (!this.ctx || !this.voiceBus || !this.musicBus) return null;
    const existing = this.slots.get(item.clip.id);
    if (existing && existing.url === item.streamUrl && existing.bus === item.bus) {
      return existing;
    }
    if (existing) {
      this.destroySlot(item.clip.id);
    }

    if (this.slots.size >= this.maxSlots) {
      this.evictInactiveSlots(this.ctx.currentTime, this.maxSlots - 1);
    }

    const el = document.createElement("audio");
    el.crossOrigin = "anonymous";
    el.preload = "auto";
    el.src = item.streamUrl;

    try {
      const sourceNode = this.ctx.createMediaElementSource(el);
      const gainNode = this.ctx.createGain();
      gainNode.gain.value = 0;
      sourceNode.connect(gainNode);
      gainNode.connect(item.bus === "voice" ? this.voiceBus : this.musicBus);
      const slot: ClipAudioSlot = {
        clipId: item.clip.id,
        bus: item.bus,
        url: item.streamUrl,
        el,
        sourceNode,
        gainNode,
        pendingSeekSec: null,
        isSilenced: true,
        silencedAtMs: null,
        lastLinearGain: 0,
        onLoadedMetadata: () => {
          if (slot.pendingSeekSec === null || el.seeking) return;
          const raw = slot.pendingSeekSec;
          slot.pendingSeekSec = null;
          const dur =
            Number.isFinite(el.duration) && el.duration > 0 ? el.duration : null;
          const clamped = dur !== null ? Math.min(raw, Math.max(0, dur - 0.05)) : raw;
          if (Math.abs(el.currentTime - clamped) > 0.05) {
            try {
              el.currentTime = clamped;
            } catch {
              // Ignore seek failure
            }
          }
        },
      };
      el.addEventListener("loadedmetadata", slot.onLoadedMetadata);
      this.slots.set(item.clip.id, slot);
      return slot;
    } catch {
      return null;
    }
  }

  private silenceSlot(slot: ClipAudioSlot, currentAudioTime: number): void {
    if (!slot.isSilenced) {
      if (this.ctx) {
        slot.gainNode.gain.cancelScheduledValues(currentAudioTime);
        slot.gainNode.gain.setTargetAtTime(0, currentAudioTime, 0.015);
      }
      slot.isSilenced = true;
      slot.silencedAtMs = this.getClockMs(currentAudioTime);
      slot.lastLinearGain = 0;
    }
    if (!slot.el.paused) {
      slot.el.pause();
    }
  }

  private evictInactiveSlots(
    currentAudioTime: number,
    maxAllowed: number = this.maxSlots,
  ): void {
    if (this.slots.size <= maxAllowed) return;

    const nowMs = this.getClockMs(currentAudioTime);

    // Pass 1: evict LRU inactive slots whose 100ms silence grace window has elapsed
    for (const [clipId, slot] of this.slots) {
      if (this.slots.size <= maxAllowed) return;
      if (this.activeSlotIds.has(clipId) || this.nextActiveSlotIds.has(clipId)) {
        continue;
      }
      if (
        slot.silencedAtMs !== null &&
        nowMs - slot.silencedAtMs < SILENCE_GRACE_WINDOW_MS
      ) {
        continue;
      }
      this.destroySlot(clipId);
    }

    // Pass 2: hard cap pressure fallback — reclaim recently-silenced inactive slots if still over budget
    if (this.slots.size <= maxAllowed) return;
    for (const [clipId] of this.slots) {
      if (this.slots.size <= maxAllowed) return;
      if (this.activeSlotIds.has(clipId) || this.nextActiveSlotIds.has(clipId)) {
        continue;
      }
      this.destroySlot(clipId);
    }
  }

  private destroySlot(clipId: string): void {
    const slot = this.slots.get(clipId);
    if (!slot) return;
    try {
      slot.el.removeEventListener("loadedmetadata", slot.onLoadedMetadata);
      slot.el.pause();
      slot.el.removeAttribute("src");
      slot.el.load();
      slot.sourceNode.disconnect();
      slot.gainNode.disconnect();
    } catch {
      // Ignore cleanup errors
    }
    this.slots.delete(clipId);
    this.activeSlotIds.delete(clipId);
  }

  private resolveMediaMap(
    mediaById: ReadonlyMap<string, MediaAsset> | undefined,
    mediaPool: readonly MediaAsset[] | undefined,
  ): ReadonlyMap<string, MediaAsset> {
    if (mediaById) return mediaById;
    if (!mediaPool) return this.cachedMediaById;
    if (mediaPool !== this.lastMediaPoolRef) {
      this.lastMediaPoolRef = mediaPool;
      const map = new Map<string, MediaAsset>();
      for (let i = 0; i < mediaPool.length; i += 1) {
        map.set(mediaPool[i].id, mediaPool[i]);
      }
      this.cachedMediaById = map;
    }
    return this.cachedMediaById;
  }

  sync(params: {
    tracks: Track[];
    mediaPool?: MediaAsset[];
    mediaById?: ReadonlyMap<string, MediaAsset>;
    audioIndex?: AudioTrackIndex;
    playheadSec: number;
    isPlaying: boolean;
    getStreamUrl: (mediaId: string) => string;
  }): void {
    const { tracks, mediaPool, mediaById, playheadSec, isPlaying, getStreamUrl } = params;

    if (
      tracks !== this.lastTracksRef ||
      (params.audioIndex !== undefined && params.audioIndex !== this.cachedAudioIndex)
    ) {
      this.lastTracksRef = tracks;
      this.cachedAudioIndex = params.audioIndex ?? compileAudioTrackIndex(tracks);
      if (this.slots.size > 0) {
        const validIds = this.cachedAudioIndex.timelineClipIds;
        for (const clipId of Array.from(this.slots.keys())) {
          if (!validIds.has(clipId)) {
            this.destroySlot(clipId);
          }
        }
      }
    }

    if (!isPlaying) {
      if (this.activeSlotIds.size > 0) {
        const currentAudioTime = this.ctx?.currentTime ?? 0;
        for (const clipId of this.activeSlotIds) {
          const slot = this.slots.get(clipId);
          if (slot) {
            this.silenceSlot(slot, currentAudioTime);
          }
        }
        this.activeSlotIds.clear();
      }
      this.nextActiveSlotIds.clear();
      if (this.slots.size > this.maxSlots) {
        this.evictInactiveSlots(this.ctx?.currentTime ?? 0);
      }
      return;
    }

    const audioIndex = this.cachedAudioIndex ?? compileAudioTrackIndex(tracks);
    const mediaMap = this.resolveMediaMap(mediaById, mediaPool);

    const resolvePlayableMedia = (clip: Clip): MediaAsset | null => {
      if (clip.payload.kind !== "media") return null;
      const asset = mediaMap.get(clip.payload.media_id);
      if (!asset || !asset.path) return null;
      if (asset.kind === "image" || asset.kind === "document") return null;
      if (asset.kind === "video" && asset.intelligence.has_audio === false) {
        return null;
      }
      return asset;
    };

    const activeSources = this.activeSourcesBuf;
    activeSources.length = 0;
    const activeClips = this.activeClipsBuf;

    let hasActiveA1Voice = false;
    let hasActiveVoice = false;

    collectActiveClipsAt(audioIndex.a1, playheadSec, activeClips);
    for (let i = 0; i < activeClips.length; i += 1) {
      const clip = activeClips[i];
      const asset = resolvePlayableMedia(clip);
      if (asset) {
        hasActiveA1Voice = true;
        hasActiveVoice = true;
        activeSources.push({
          clip,
          bus: "voice",
          streamUrl: getStreamUrl(asset.id),
        });
      }
    }

    // Deduplicate overlapping V1 audio when an explicit A1 voice clip is active (unless V1 is soloed)
    if (!hasActiveA1Voice || audioIndex.v1Solo) {
      collectActiveClipsAt(audioIndex.v1, playheadSec, activeClips);
      for (let i = 0; i < activeClips.length; i += 1) {
        const clip = activeClips[i];
        const asset = resolvePlayableMedia(clip);
        if (asset) {
          hasActiveVoice = true;
          activeSources.push({
            clip,
            bus: "voice",
            streamUrl: getStreamUrl(asset.id),
          });
        }
      }
    }

    collectActiveClipsAt(audioIndex.v2, playheadSec, activeClips);
    for (let i = 0; i < activeClips.length; i += 1) {
      const clip = activeClips[i];
      const asset = resolvePlayableMedia(clip);
      if (asset) {
        activeSources.push({
          clip,
          bus: "music",
          streamUrl: getStreamUrl(asset.id),
        });
      }
    }

    collectActiveClipsAt(audioIndex.a2, playheadSec, activeClips);
    for (let i = 0; i < activeClips.length; i += 1) {
      const clip = activeClips[i];
      const asset = resolvePlayableMedia(clip);
      if (asset) {
        activeSources.push({
          clip,
          bus: "music",
          streamUrl: getStreamUrl(asset.id),
        });
      }
    }

    // Silence only slots transitioning from active to inactive
    const nextActiveIds = this.nextActiveSlotIds;
    nextActiveIds.clear();
    for (let i = 0; i < activeSources.length; i += 1) {
      nextActiveIds.add(activeSources[i].clip.id);
    }

    if (this.activeSlotIds.size > 0) {
      const currentAudioTime = this.ctx?.currentTime ?? 0;
      for (const clipId of this.activeSlotIds) {
        if (!nextActiveIds.has(clipId)) {
          const slot = this.slots.get(clipId);
          if (slot) {
            this.silenceSlot(slot, currentAudioTime);
          }
          this.activeSlotIds.delete(clipId);
        }
      }
    }

    if (activeSources.length === 0) {
      if (this.slots.size > this.maxSlots) {
        this.evictInactiveSlots(this.ctx?.currentTime ?? 0);
      }
      return;
    }
    if (!this.ensureContext() || !this.ctx) return;

    const now = this.ctx.currentTime;
    for (let i = 0; i < activeSources.length; i += 1) {
      const item = activeSources[i];
      const slot = this.getOrCreateSlot(item);
      if (!slot) continue;

      const { sourceSec: rawTarget, instantaneousRate } = computeClipSourceTiming(
        item.clip,
        playheadSec,
      );
      const dur = Number.isFinite(slot.el.duration) && slot.el.duration > 0
        ? slot.el.duration
        : null;
      const targetSec = dur !== null ? Math.min(rawTarget, Math.max(0, dur - 0.05)) : rawTarget;

      if (dur !== null && rawTarget >= dur) {
        this.silenceSlot(slot, now);
        this.activeSlotIds.delete(item.clip.id);
        continue;
      }

      if (Math.abs(slot.el.playbackRate - instantaneousRate) > 0.01) {
        try {
          slot.el.playbackRate = instantaneousRate;
        } catch {
          // Ignore unsupported rate
        }
      }

      if (slot.el.readyState < 1) {
        slot.pendingSeekSec = targetSec;
      } else if (
        !slot.el.seeking &&
        Math.abs(slot.el.currentTime - targetSec) > 0.10
      ) {
        slot.pendingSeekSec = null;
        try {
          slot.el.currentTime = targetSec;
        } catch {
          // Element may still be loading metadata
        }
      }

      const env = computeClipEnvelopeGain(item.clip, playheadSec);
      let gainDb = item.clip.audio.gain_db;
      if (item.bus === "music" && hasActiveVoice && item.clip.audio.ducking_enabled) {
        const duckTarget = Number.isFinite(item.clip.audio.duck_target_db)
          ? item.clip.audio.duck_target_db
          : -18;
        gainDb = Math.min(gainDb, duckTarget);
      }
      const linearGain = dbToLinear(gainDb) * env;
      if (slot.isSilenced || Math.abs(linearGain - slot.lastLinearGain) > 1e-6) {
        slot.gainNode.gain.cancelScheduledValues(now);
        slot.gainNode.gain.setTargetAtTime(linearGain, now, 0.03);
        slot.isSilenced = false;
        slot.lastLinearGain = linearGain;
      }
      slot.silencedAtMs = null;
      this.touchSlot(item.clip.id, slot);
      this.activeSlotIds.add(item.clip.id);

      if (slot.el.paused) {
        void slot.el.play().catch(() => {});
      }
    }

    if (this.slots.size > this.maxSlots) {
      this.evictInactiveSlots(now);
    }
  }

  getLiveLevels(): LiveAudioLevels {
    if (!this.voiceAnalyser || !this.musicAnalyser || !this.voiceBuf || !this.musicBuf) {
      return { voicePct: 0, musicPct: 0, momentaryLufs: null };
    }
    const sampleRmsDb = (
      analyser: AnalyserNode,
      buf: Float32Array<ArrayBuffer>,
    ): number => {
      analyser.getFloatTimeDomainData(buf);
      let sum = 0;
      for (let i = 0; i < buf.length; i++) {
        sum += buf[i] * buf[i];
      }
      const rms = Math.sqrt(sum / Math.max(1, buf.length));
      if (rms < 1e-5) return -72;
      return 20 * Math.log10(rms);
    };

    const voiceDb = sampleRmsDb(this.voiceAnalyser, this.voiceBuf);
    const musicDb = sampleRmsDb(this.musicAnalyser, this.musicBuf);
    const dbToPct = (db: number) =>
      Math.max(0, Math.min(100, ((db + 54) / 54) * 100));

    const combinedLin =
      Math.pow(10, voiceDb / 10) + Math.pow(10, musicDb / 10);
    const combinedDb = combinedLin > 1e-7 ? 10 * Math.log10(combinedLin) : null;

    return {
      voicePct: voiceDb <= -68 ? 0 : dbToPct(voiceDb),
      musicPct: musicDb <= -68 ? 0 : dbToPct(musicDb),
      momentaryLufs:
        combinedDb !== null && combinedDb > -65 ? combinedDb - 0.691 : null,
    };
  }

  dispose(): void {
    this.disposed = true;
    for (const clipId of Array.from(this.slots.keys())) {
      this.destroySlot(clipId);
    }
    this.activeSlotIds.clear();
    this.nextActiveSlotIds.clear();
    this.activeSourcesBuf.length = 0;
    this.activeClipsBuf.length = 0;
    this.lastTracksRef = null;
    this.cachedAudioIndex = null;
    this.lastMediaPoolRef = null;
    this.cachedMediaById = new Map();
    if (this.ctx) {
      void this.ctx.close().catch(() => {});
      this.ctx = null;
    }
    this.voiceBus = null;
    this.musicBus = null;
    this.voiceAnalyser = null;
    this.musicAnalyser = null;
  }
}
