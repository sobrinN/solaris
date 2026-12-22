import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  clampClipTimingEdit,
  computeKeyboardClipEdit,
  computePlayheadKeySeek,
  computeSplitterKeyHeight,
  formatClipAriaLabel,
  getTimelineHeightPreset,
  matchesSplitShortcut,
  nextTimelineHeightPreset,
  shouldIgnoreSpaceShortcut,
  shouldIgnoreSplitShortcut,
  SPACE_INTERACTIVE_CONTROL_SELECTOR,
} from "./timelineKeyboard.ts";

describe("formatClipAriaLabel", () => {
  it("includes label, track code, start time, duration, and lock state", () => {
    const unlocked = formatClipAriaLabel(
      { label: "intro-a-roll.mp4", start_sec: 1.5, duration_sec: 8 },
      "V1",
      false,
    );
    assert.equal(unlocked, "intro-a-roll.mp4 8.0s, track V1, starts at 1.50s, duration 8.00s");

    const locked = formatClipAriaLabel(
      { label: "voiceover.wav", start_sec: 0, duration_sec: 4.25 },
      "A1",
      true,
    );
    assert.equal(locked, "voiceover.wav 4.3s, track A1, starts at 0.00s, duration 4.25s, locked");
  });
});

describe("computeKeyboardClipEdit", () => {
  const clip = {
    id: "c1",
    label: "intro-a-roll.mp4",
    start_sec: 2,
    duration_sec: 5,
    source_in_sec: 1,
  };
  const track = { code: "V1", locked: false };

  it("nudges start by 0.1s with ArrowLeft/ArrowRight and 1s with Shift", () => {
    const right = computeKeyboardClipEdit(clip, track, "ArrowRight", {
      shiftKey: false,
      altKey: false,
    });
    assert.equal(right.handled, true);
    assert.deepEqual(right.patch, { new_start_sec: 2.1 });
    assert.match(right.announcement ?? "", /2\.10s/);

    const shiftLeft = computeKeyboardClipEdit(clip, track, "ArrowLeft", {
      shiftKey: true,
      altKey: false,
    });
    assert.equal(shiftLeft.handled, true);
    assert.deepEqual(shiftLeft.patch, { new_start_sec: 1 });
  });

  it("clamps nudge start at 0s", () => {
    const res = computeKeyboardClipEdit(
      { ...clip, start_sec: 0.2 },
      track,
      "ArrowLeft",
      { shiftKey: true, altKey: false },
    );
    assert.deepEqual(res.patch, { new_start_sec: 0 });
  });

  it("trims start edge with Alt+ArrowLeft/ArrowRight", () => {
    const trimIn = computeKeyboardClipEdit(clip, track, "ArrowRight", {
      shiftKey: false,
      altKey: true,
    });
    assert.equal(trimIn.handled, true);
    assert.deepEqual(trimIn.patch, {
      new_start_sec: 2.1,
      new_duration_sec: 4.9,
      new_source_in_sec: 1.1,
    });

    const trimOut = computeKeyboardClipEdit(clip, track, "ArrowLeft", {
      shiftKey: false,
      altKey: true,
    });
    assert.deepEqual(trimOut.patch, {
      new_start_sec: 1.9,
      new_duration_sec: 5.1,
      new_source_in_sec: 0.9,
    });
  });

  it("trims duration with Alt+Shift+ArrowLeft/ArrowRight and respects media duration", () => {
    const shorter = computeKeyboardClipEdit(clip, track, "ArrowLeft", {
      shiftKey: true,
      altKey: true,
    });
    assert.deepEqual(shorter.patch, { new_duration_sec: 4.9 });

    const capped = computeKeyboardClipEdit(
      clip,
      track,
      "ArrowRight",
      { shiftKey: true, altKey: true },
      { maxMediaDurationSec: 6.05 },
    );
    assert.deepEqual(capped.patch, { new_duration_sec: 5.05 });
  });

  it("announces lock state without mutating locked tracks", () => {
    const res = computeKeyboardClipEdit(
      clip,
      { code: "V1", locked: true },
      "ArrowRight",
      { shiftKey: false, altKey: false },
    );
    assert.equal(res.handled, true);
    assert.equal(res.locked, true);
    assert.equal(res.patch, undefined);
    assert.match(res.announcement ?? "", /locked/i);
  });

  it("delegates to group move when multi-selected", () => {
    const res = computeKeyboardClipEdit(
      clip,
      track,
      "ArrowRight",
      { shiftKey: true, altKey: false },
      { isMultiSelected: true },
    );
    assert.equal(res.handled, true);
    assert.equal(res.isGroupMove, true);
    assert.equal(res.groupDeltaSec, 1);
  });
});

describe("clampClipTimingEdit", () => {
  const clip = { start_sec: 1, duration_sec: 4, source_in_sec: 0.5 };

  it("clamps start, duration, and source_in cleanly", () => {
    assert.deepEqual(clampClipTimingEdit(clip, "start", -2), { new_start_sec: 0 });
    assert.deepEqual(clampClipTimingEdit(clip, "duration", 0.01), { new_duration_sec: 0.15 });
    assert.deepEqual(clampClipTimingEdit(clip, "duration", 10, 6), { new_duration_sec: 5.5 });
    assert.deepEqual(clampClipTimingEdit(clip, "source_in", 3, 6), {
      new_source_in_sec: 3,
      new_duration_sec: 3,
    });
  });
});

describe("computePlayheadKeySeek", () => {
  it("supports arrow, shift+arrow, page, home, and end keys", () => {
    assert.equal(computePlayheadKeySeek(2, 12, "ArrowRight", false), 2.1);
    assert.equal(computePlayheadKeySeek(2, 12, "ArrowLeft", true), 1);
    assert.equal(computePlayheadKeySeek(2, 12, "PageUp", false), 7);
    assert.equal(computePlayheadKeySeek(2, 12, "PageDown", false), 0);
    assert.equal(computePlayheadKeySeek(2, 12, "Home", false), 0);
    assert.equal(computePlayheadKeySeek(2, 12, "End", false), 12);
    assert.equal(computePlayheadKeySeek(2, 12, "Tab", false), null);
  });
});

describe("timeline height presets and splitter keyboard resize", () => {
  it("cycles Compact -> Standard -> Tall -> Compact", () => {
    assert.equal(getTimelineHeightPreset(176).label, "Compact");
    assert.equal(nextTimelineHeightPreset(176).label, "Standard");
    assert.equal(nextTimelineHeightPreset(248).label, "Tall");
    assert.equal(nextTimelineHeightPreset(360).label, "Compact");
  });

  it("resizes splitter via ArrowUp, ArrowDown, Home, End", () => {
    assert.equal(computeSplitterKeyHeight(248, "ArrowUp", false), 264);
    assert.equal(computeSplitterKeyHeight(248, "ArrowDown", true), 216);
    assert.equal(computeSplitterKeyHeight(248, "Home", false), 156);
    assert.equal(computeSplitterKeyHeight(248, "End", false), 420);
  });
});

describe("shortcut guards", () => {
  it("ignores Space on text inputs, selects, interactive controls, nested button icons, contentEditable, and native media elements", () => {
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "text" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "checkbox" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "radio" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "color" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "button" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "submit" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "reset" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "TEXTAREA" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "SELECT" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "DIV", isContentEditable: true }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "VIDEO" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "AUDIO" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "BUTTON" }), true);
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "A" }), true);
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "A",
        getAttribute: (name) => (name === "href" ? "/export" : null),
      }),
      true,
    );
    // Nested icon targets inside buttons match via closest(SPACE_INTERACTIVE_CONTROL_SELECTOR)
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "svg",
        closest: (selector) => (selector === SPACE_INTERACTIVE_CONTROL_SELECTOR ? { tagName: "BUTTON" } : null),
      }),
      true,
    );
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "SPAN",
        closest: (selector) => (selector === SPACE_INTERACTIVE_CONTROL_SELECTOR ? { tagName: "BUTTON" } : null),
      }),
      true,
    );
    // Non-clip ARIA interactive roles
    for (const role of ["button", "tab", "switch", "menuitem", "checkbox", "radio", "combobox", "listbox"]) {
      assert.equal(
        shouldIgnoreSpaceShortcut({
          tagName: "DIV",
          getAttribute: (name) => (name === "role" ? role : null),
        }),
        true,
        `expected role="${role}" to ignore global Space`,
      );
    }

    // Timeline clips, range sliders, splitters, and plain containers still allow Space play/pause
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "DIV",
        getAttribute: (name) => {
          if (name === "role") return "button";
          if (name === "data-timeline-clip-id") return "clip-1";
          return null;
        },
        closest: () => null,
      }),
      false,
    );
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "INPUT", type: "range" }), false);
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "slider" : null),
        closest: () => null,
      }),
      false,
    );
    assert.equal(
      shouldIgnoreSpaceShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "separator" : null),
        closest: () => null,
      }),
      false,
    );
    assert.equal(shouldIgnoreSpaceShortcut({ tagName: "DIV" }), false);
  });

  it("ignores bare Split shortcut on interactive controls, sliders, links, and splitters while allowing timeline clips and plain containers", () => {
    assert.equal(shouldIgnoreSplitShortcut({ tagName: "BUTTON" }), true);
    assert.equal(shouldIgnoreSplitShortcut({ tagName: "INPUT", type: "color" }), true);
    assert.equal(shouldIgnoreSplitShortcut({ tagName: "INPUT", type: "range" }), true);
    assert.equal(
      shouldIgnoreSplitShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "slider" : null),
      }),
      true,
    );
    assert.equal(
      shouldIgnoreSplitShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "separator" : null),
      }),
      true,
    );
    assert.equal(
      shouldIgnoreSplitShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "link" : null),
      }),
      true,
    );
    assert.equal(
      shouldIgnoreSplitShortcut({
        tagName: "DIV",
        getAttribute: (name) => (name === "role" ? "tab" : null),
      }),
      true,
    );
    assert.equal(
      shouldIgnoreSplitShortcut({
        tagName: "DIV",
        getAttribute: (name) => {
          if (name === "role") return "button";
          if (name === "data-timeline-clip-id") return "clip-1";
          return null;
        },
        closest: () => null,
      }),
      false,
    );
    assert.equal(shouldIgnoreSplitShortcut({ tagName: "DIV" }), false);
  });

  it("requires Ctrl/Cmd+Shift+S by default, rejects Shift+S/Ctrl+S/Alt+S, and allows bare S only when single-key shortcuts are enabled", () => {
    const bareS = { key: "s", shiftKey: false, metaKey: false, ctrlKey: false, altKey: false };
    const shiftS = { key: "S", shiftKey: true, metaKey: false, ctrlKey: false, altKey: false };
    const ctrlShiftS = { key: "S", shiftKey: true, metaKey: false, ctrlKey: true, altKey: false };
    const cmdShiftS = { key: "S", shiftKey: true, metaKey: true, ctrlKey: false, altKey: false };
    const ctrlS = { key: "s", shiftKey: false, metaKey: false, ctrlKey: true, altKey: false };
    const cmdS = { key: "s", shiftKey: false, metaKey: true, ctrlKey: false, altKey: false };
    const altS = { key: "s", shiftKey: false, metaKey: false, ctrlKey: false, altKey: true };
    const altShiftS = { key: "S", shiftKey: true, metaKey: false, ctrlKey: false, altKey: true };
    const ctrlAltShiftS = { key: "S", shiftKey: true, metaKey: false, ctrlKey: true, altKey: true };
    const cmdAltShiftS = { key: "S", shiftKey: true, metaKey: true, ctrlKey: false, altKey: true };

    assert.equal(matchesSplitShortcut(bareS, false), false);
    assert.equal(matchesSplitShortcut(shiftS, false), false);
    assert.equal(matchesSplitShortcut(ctrlShiftS, false), true);
    assert.equal(matchesSplitShortcut(cmdShiftS, false), true);
    assert.equal(matchesSplitShortcut(ctrlS, false), false);
    assert.equal(matchesSplitShortcut(cmdS, false), false);
    assert.equal(matchesSplitShortcut(altS, false), false);
    assert.equal(matchesSplitShortcut(altShiftS, false), false);
    assert.equal(matchesSplitShortcut(ctrlAltShiftS, false), false);
    assert.equal(matchesSplitShortcut(cmdAltShiftS, false), false);

    assert.equal(matchesSplitShortcut(bareS, true), true);
    assert.equal(matchesSplitShortcut(shiftS, true), false);
    assert.equal(matchesSplitShortcut(ctrlShiftS, true), true);
    assert.equal(matchesSplitShortcut(cmdShiftS, true), true);
    assert.equal(matchesSplitShortcut(ctrlS, true), false);
    assert.equal(matchesSplitShortcut(cmdS, true), false);
    assert.equal(matchesSplitShortcut(altS, true), false);
    assert.equal(matchesSplitShortcut(altShiftS, true), false);
    assert.equal(matchesSplitShortcut(ctrlAltShiftS, true), false);
    assert.equal(matchesSplitShortcut(cmdAltShiftS, true), false);
  });
});
