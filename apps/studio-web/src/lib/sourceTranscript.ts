import type { TranscriptWord } from "@solaris/engine-client";

export interface TranscriptCue {
  id: string;
  startSec: number;
  endSec: number;
  text: string;
  wordCount: number;
}

export interface GroupTranscriptOptions {
  maxWords?: number;
  maxChars?: number;
  maxDurationSec?: number;
  maxGapSec?: number;
}

const DEFAULT_MAX_WORDS = 8;
const DEFAULT_MAX_CHARS = 48;
const DEFAULT_MAX_DURATION_SEC = 4.0;
const DEFAULT_MAX_GAP_SEC = 0.75;
const FALLBACK_WORD_DURATION_SEC = 0.25;
const SENTENCE_END_RE = /[.!?]["')\]]*$/;

/**
 * Normalizes cue text for safe inclusion in a WebVTT cue payload.
 * Collapses newlines/control whitespace into single spaces so blank lines
 * cannot prematurely terminate a cue, and escapes WebVTT special characters
 * (`&`, `<`, `>`) so arrow sequences (`-->`) cannot corrupt cue parsing.
 */
export function sanitizeWebVttText(text: string): string {
  const collapsed = text.replace(/\s+/g, " ").trim();
  if (!collapsed) return "";
  return collapsed
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;");
}

/**
 * Formats seconds as a valid WebVTT timestamp (`HH:MM:SS.mmm`), rounding to the
 * nearest millisecond so minute and hour rollovers never emit `60` or `1000`.
 */
export function formatWebVttTimestamp(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return "00:00:00.000";
  }
  const totalMs = Math.round(seconds * 1000);
  const hours = Math.floor(totalMs / 3_600_000);
  const minutes = Math.floor((totalMs % 3_600_000) / 60_000);
  const secs = Math.floor((totalMs % 60_000) / 1000);
  const ms = totalMs % 1000;
  return (
    `${String(hours).padStart(2, "0")}:` +
    `${String(minutes).padStart(2, "0")}:` +
    `${String(secs).padStart(2, "0")}.` +
    `${String(ms).padStart(3, "0")}`
  );
}

/**
 * Formats a cue start time for compact UI display (`MM:SS.d`, or `HH:MM:SS.d`
 * for clips one hour or longer).
 */
export function formatCueTimestamp(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) {
    return "00:00.0";
  }
  const totalTenths = Math.round(seconds * 10);
  const hours = Math.floor(totalTenths / 36_000);
  const minutes = Math.floor((totalTenths % 36_000) / 600);
  const secs = Math.floor((totalTenths % 600) / 10);
  const tenths = totalTenths % 10;
  const mmss = `${String(minutes).padStart(2, "0")}:${String(secs).padStart(2, "0")}.${tenths}`;
  return hours > 0 ? `${String(hours).padStart(2, "0")}:${mmss}` : mmss;
}

interface NormalizedWord {
  word: string;
  startSec: number;
  endSec: number;
}

function normalizeWords(words: readonly TranscriptWord[]): NormalizedWord[] {
  const normalized: NormalizedWord[] = [];
  for (const item of words) {
    if (!item || typeof item.word !== "string") continue;
    const cleaned = item.word.replace(/\s+/g, " ").trim();
    if (!cleaned) continue;
    if (!Number.isFinite(item.start_sec)) continue;
    const startSec = Math.max(0, item.start_sec);
    const rawEnd = item.end_sec;
    const endSec =
      Number.isFinite(rawEnd) && rawEnd > startSec
        ? rawEnd
        : startSec + FALLBACK_WORD_DURATION_SEC;
    normalized.push({ word: cleaned, startSec, endSec });
  }
  normalized.sort((a, b) => a.startSec - b.startSec);
  return normalized;
}

/**
 * Groups word-level transcript entries into readable timed cues suitable for
 * both WebVTT `<track>` captions and a synchronized transcript panel.
 */
export function groupTranscriptWordsToCues(
  words: readonly TranscriptWord[],
  options: GroupTranscriptOptions = {},
): TranscriptCue[] {
  const normalized = normalizeWords(words);
  if (normalized.length === 0) return [];

  const maxWords = Math.max(1, options.maxWords ?? DEFAULT_MAX_WORDS);
  const maxChars = Math.max(8, options.maxChars ?? DEFAULT_MAX_CHARS);
  const maxDurationSec = Math.max(0.5, options.maxDurationSec ?? DEFAULT_MAX_DURATION_SEC);
  const maxGapSec = Math.max(0.1, options.maxGapSec ?? DEFAULT_MAX_GAP_SEC);

  const cues: TranscriptCue[] = [];
  let bucket: NormalizedWord[] = [];
  let bucketText = "";

  const flush = () => {
    if (bucket.length === 0) return;
    const startSec = bucket[0].startSec;
    const maxEnd = bucket.reduce((acc, w) => Math.max(acc, w.endSec), startSec);
    const endSec = maxEnd > startSec ? maxEnd : startSec + FALLBACK_WORD_DURATION_SEC;
    cues.push({
      id: `cue-${cues.length + 1}`,
      startSec,
      endSec,
      text: bucketText,
      wordCount: bucket.length,
    });
    bucket = [];
    bucketText = "";
  };

  for (const entry of normalized) {
    if (bucket.length === 0) {
      bucket.push(entry);
      bucketText = entry.word;
      continue;
    }

    const prev = bucket[bucket.length - 1];
    const gap = entry.startSec - prev.endSec;
    const nextText = `${bucketText} ${entry.word}`;
    const nextDuration = Math.max(entry.endSec, prev.endSec) - bucket[0].startSec;
    const prevEndedSentence = SENTENCE_END_RE.test(prev.word);

    const shouldBreak =
      prevEndedSentence ||
      gap > maxGapSec ||
      bucket.length >= maxWords ||
      nextText.length > maxChars ||
      nextDuration > maxDurationSec;

    if (shouldBreak) {
      flush();
      bucket.push(entry);
      bucketText = entry.word;
    } else {
      bucket.push(entry);
      bucketText = nextText;
    }
  }

  flush();
  return cues;
}

/**
 * Serializes grouped transcript cues into a valid `WEBVTT` string.
 * Returns an empty string when there are no cues.
 */
export function buildWebVttFromCues(cues: readonly TranscriptCue[]): string {
  if (cues.length === 0) return "";
  const blocks: string[] = [];
  for (let i = 0; i < cues.length; i += 1) {
    const cue = cues[i];
    const safeText = sanitizeWebVttText(cue.text);
    if (!safeText) continue;
    const start = formatWebVttTimestamp(cue.startSec);
    const end = formatWebVttTimestamp(
      cue.endSec > cue.startSec ? cue.endSec : cue.startSec + FALLBACK_WORD_DURATION_SEC,
    );
    blocks.push(`${blocks.length + 1}\n${start} --> ${end}\n${safeText}`);
  }
  if (blocks.length === 0) return "";
  return `WEBVTT\n\n${blocks.join("\n\n")}\n`;
}

/**
 * Convenience helper to convert `TranscriptWord[]` directly into WebVTT text.
 */
export function buildWebVttFromTranscript(
  words: readonly TranscriptWord[],
  options?: GroupTranscriptOptions,
): string {
  return buildWebVttFromCues(groupTranscriptWordsToCues(words, options));
}

/**
 * Finds the index of the cue active at `currentTimeSec`, or `-1` when playback
 * is outside all cue ranges.
 */
export function findActiveCueIndex(
  cues: readonly TranscriptCue[],
  currentTimeSec: number,
): number {
  if (cues.length === 0 || !Number.isFinite(currentTimeSec) || currentTimeSec < 0) {
    return -1;
  }

  for (let i = 0; i < cues.length; i += 1) {
    const cue = cues[i];
    if (currentTimeSec >= cue.startSec && currentTimeSec < cue.endSec) {
      return i;
    }
  }

  for (let i = cues.length - 1; i >= 0; i -= 1) {
    if (currentTimeSec === cues[i].endSec) {
      return i;
    }
  }

  return -1;
}
