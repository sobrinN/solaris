import assert from "node:assert/strict";
import test from "node:test";
import {
  formatAddFxGradeAnnouncement,
  formatAddMediaAnnouncement,
  formatClipTrimOrMoveAnnouncement,
  formatDeleteAnnouncement,
  formatGroupMoveAnnouncement,
  formatLockedSkippedSuffix,
  formatQaCompleteAnnouncement,
  formatQaStartAnnouncement,
  formatRedoAnnouncement,
  formatSplitAnnouncement,
  formatTrackFlagAnnouncement,
  formatUndoAnnouncement,
} from "./statusAnnouncements.ts";

test("formats undo, redo, and track flag announcements concisely", () => {
  assert.equal(formatUndoAnnouncement(), "Undid last edit");
  assert.equal(formatRedoAnnouncement(), "Redid last edit");

  assert.equal(formatTrackFlagAnnouncement("V1", "muted", true), "Muted track V1");
  assert.equal(formatTrackFlagAnnouncement("V1", "muted", false), "Unmuted track V1");
  assert.equal(formatTrackFlagAnnouncement("A1", "solo", true), "Soloed track A1");
  assert.equal(formatTrackFlagAnnouncement("A1", "solo", false), "Unsoloed track A1");
  assert.equal(formatTrackFlagAnnouncement("FX", "locked", true), "Locked track FX");
  assert.equal(formatTrackFlagAnnouncement("FX", "locked", false), "Unlocked track FX");
});

test("formats split, delete, and group move announcements with locked-clip skip counts", () => {
  assert.equal(formatLockedSkippedSuffix(0), "");
  assert.equal(formatLockedSkippedSuffix(1), " (skipped 1 locked clip)");
  assert.equal(formatLockedSkippedSuffix(3), " (skipped 3 locked clips)");

  assert.equal(formatSplitAnnouncement(1, 2.4), "Split 1 clip at 2.40s");
  assert.equal(
    formatSplitAnnouncement(2, 5.125, 1),
    "Split 2 clips at 5.13s (skipped 1 locked clip)",
  );

  assert.equal(formatDeleteAnnouncement(1), "Deleted 1 clip");
  assert.equal(
    formatDeleteAnnouncement(3, 2),
    "Deleted 3 clips (skipped 2 locked clips)",
  );

  assert.equal(formatGroupMoveAnnouncement(2, 0.5), "Moved 2 clips by +0.50s");
  assert.equal(
    formatGroupMoveAnnouncement(1, -1.25, 1),
    "Moved 1 clip by -1.25s (skipped 1 locked clip)",
  );
});

test("formats clip trim, clip move, FX grade, and media placement announcements", () => {
  assert.equal(
    formatClipTrimOrMoveAnnouncement("Intro", { new_start_sec: 1.5 }),
    "Intro moved to 1.50s",
  );
  assert.equal(
    formatClipTrimOrMoveAnnouncement("Intro", { new_duration_sec: 3.25 }),
    "Intro trimmed to duration 3.25s",
  );
  assert.equal(
    formatClipTrimOrMoveAnnouncement("Intro", {
      new_start_sec: 0.75,
      new_duration_sec: 2.5,
      new_source_in_sec: 0.25,
    }),
    "Intro trimmed: start 0.75s, duration 2.50s",
  );
  assert.equal(
    formatClipTrimOrMoveAnnouncement("Intro", { new_source_in_sec: 0.8 }),
    "Intro source in set to 0.80s",
  );
  assert.equal(formatAddFxGradeAnnouncement(4.2), "Added FX grade clip at 4.20s");
  assert.equal(
    formatAddMediaAnnouncement("clip.mp4", "V1 Video", 1.25),
    "Placed clip.mp4 on V1 Video at 1.3s",
  );
});

test("formats Director QA start and completion summaries with pass/fail, score, issues, and warnings", () => {
  assert.equal(formatQaStartAnnouncement(), "Running Director QA");

  assert.equal(
    formatQaCompleteAnnouncement({
      passed: true,
      score: 94,
      checks: [
        {
          id: "c1",
          category: "audio",
          severity: "pass",
          message: "Loudness OK",
          time_sec: 0,
          auto_fixed: false,
        },
        {
          id: "c2",
          category: "visual",
          severity: "warning",
          message: "Slight contrast dip",
          time_sec: 1,
          auto_fixed: false,
        },
      ],
    }),
    "Director QA passed, score 94 out of 100, 0 issues, 1 warning",
  );

  assert.equal(
    formatQaCompleteAnnouncement({
      passed: false,
      score: 62,
      checks: [
        {
          id: "c1",
          category: "caption",
          severity: "issue",
          message: "Caption overlap",
          time_sec: 2,
          auto_fixed: false,
        },
        {
          id: "c2",
          category: "gfx",
          severity: "issue",
          message: "Low contrast",
          time_sec: 3,
          auto_fixed: false,
        },
        {
          id: "c3",
          category: "audio",
          severity: "warning",
          message: "Peak near 0dB",
          time_sec: 4,
          auto_fixed: false,
        },
        {
          id: "c4",
          category: "pacing",
          severity: "warning",
          message: "Long static shot",
          time_sec: 5,
          auto_fixed: false,
        },
      ],
    }),
    "Director QA failed, score 62 out of 100, 2 issues, 2 warnings",
  );
});
