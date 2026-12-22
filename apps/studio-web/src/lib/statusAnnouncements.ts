import type { QaReport } from "@solaris/engine-client";

export type TrackFlagField = "muted" | "solo" | "locked";

export interface ClipTrimOrMovePatch {
  new_start_sec?: number;
  new_duration_sec?: number;
  new_source_in_sec?: number;
}

function pluralize(count: number, singular: string, plural = `${singular}s`): string {
  return `${count} ${count === 1 ? singular : plural}`;
}

function formatSeconds(sec: number, digits = 2): string {
  const safe = Number.isFinite(sec) ? Math.max(0, sec) : 0;
  return `${safe.toFixed(digits)}s`;
}

function formatSignedSeconds(deltaSec: number): string {
  const safe = Number.isFinite(deltaSec) ? deltaSec : 0;
  return `${safe > 0 ? "+" : ""}${safe.toFixed(2)}s`;
}

export function formatLockedSkippedSuffix(lockedSkipped: number): string {
  if (!Number.isFinite(lockedSkipped) || lockedSkipped <= 0) return "";
  return ` (skipped ${pluralize(Math.floor(lockedSkipped), "locked clip")})`;
}

export function formatUndoAnnouncement(): string {
  return "Undid last edit";
}

export function formatRedoAnnouncement(): string {
  return "Redid last edit";
}

export function formatTrackFlagAnnouncement(
  trackCode: string,
  field: TrackFlagField,
  value: boolean,
): string {
  const label = trackCode.trim() || "track";
  if (field === "muted") {
    return `${value ? "Muted" : "Unmuted"} track ${label}`;
  }
  if (field === "solo") {
    return `${value ? "Soloed" : "Unsoloed"} track ${label}`;
  }
  return `${value ? "Locked" : "Unlocked"} track ${label}`;
}

export function formatSplitAnnouncement(
  splitCount: number,
  atSec: number,
  lockedSkipped = 0,
): string {
  return `Split ${pluralize(splitCount, "clip")} at ${formatSeconds(atSec)}${formatLockedSkippedSuffix(lockedSkipped)}`;
}

export function formatDeleteAnnouncement(
  deletedCount: number,
  lockedSkipped = 0,
): string {
  return `Deleted ${pluralize(deletedCount, "clip")}${formatLockedSkippedSuffix(lockedSkipped)}`;
}

export function formatGroupMoveAnnouncement(
  movedCount: number,
  deltaSec: number,
  lockedSkipped = 0,
): string {
  return `Moved ${pluralize(movedCount, "clip")} by ${formatSignedSeconds(deltaSec)}${formatLockedSkippedSuffix(lockedSkipped)}`;
}

export function formatClipTrimOrMoveAnnouncement(
  clipLabel: string,
  patch: ClipTrimOrMovePatch,
): string {
  const label = clipLabel.trim() || "Clip";
  if (patch.new_start_sec !== undefined && patch.new_duration_sec !== undefined) {
    return `${label} trimmed: start ${formatSeconds(patch.new_start_sec)}, duration ${formatSeconds(patch.new_duration_sec)}`;
  }
  if (patch.new_duration_sec !== undefined) {
    return `${label} trimmed to duration ${formatSeconds(patch.new_duration_sec)}`;
  }
  if (patch.new_start_sec !== undefined) {
    return `${label} moved to ${formatSeconds(patch.new_start_sec)}`;
  }
  if (patch.new_source_in_sec !== undefined) {
    return `${label} source in set to ${formatSeconds(patch.new_source_in_sec)}`;
  }
  return `Updated ${label}`;
}

export function formatAddFxGradeAnnouncement(startSec: number): string {
  return `Added FX grade clip at ${formatSeconds(startSec)}`;
}

export function formatAddMediaAnnouncement(
  mediaName: string,
  trackLabel: string,
  startSec: number,
): string {
  return `Placed ${mediaName} on ${trackLabel} at ${formatSeconds(startSec, 1)}`;
}

export function formatQaStartAnnouncement(): string {
  return "Running Director QA";
}

export function formatQaCompleteAnnouncement(
  report: Pick<QaReport, "passed" | "score" | "checks">,
): string {
  let issues = 0;
  let warnings = 0;
  for (const check of report.checks) {
    if (check.severity === "issue") issues += 1;
    else if (check.severity === "warning") warnings += 1;
  }
  const status = report.passed ? "passed" : "failed";
  return `Director QA ${status}, score ${report.score} out of 100, ${pluralize(issues, "issue")}, ${pluralize(warnings, "warning")}`;
}
