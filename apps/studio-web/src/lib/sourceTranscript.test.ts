import assert from "node:assert/strict";
import { describe, it } from "node:test";
import type { TranscriptWord } from "@solaris/engine-client";
import {
  buildWebVttFromCues,
  buildWebVttFromTranscript,
  findActiveCueIndex,
  formatCueTimestamp,
  formatWebVttTimestamp,
  groupTranscriptWordsToCues,
  sanitizeWebVttText,
} from "./sourceTranscript.ts";

describe("formatWebVttTimestamp and formatCueTimestamp", () => {
  it("formats standard timestamps and handles minute/hour rollovers cleanly", () => {
    assert.equal(formatWebVttTimestamp(0), "00:00:00.000");
    assert.equal(formatWebVttTimestamp(0.2), "00:00:00.200");
    assert.equal(formatWebVttTimestamp(59.9996), "00:01:00.000");
    assert.equal(formatWebVttTimestamp(3599.9996), "01:00:00.000");
    assert.equal(formatWebVttTimestamp(3661.25), "01:01:01.250");
    assert.equal(formatWebVttTimestamp(7322.005), "02:02:02.005");
  });

  it("clamps negative and non-finite timestamps to zero", () => {
    assert.equal(formatWebVttTimestamp(-2.5), "00:00:00.000");
    assert.equal(formatWebVttTimestamp(Number.NaN), "00:00:00.000");
    assert.equal(formatWebVttTimestamp(Number.POSITIVE_INFINITY), "00:00:00.000");
    assert.equal(formatCueTimestamp(-1), "00:00.0");
    assert.equal(formatCueTimestamp(Number.NaN), "00:00.0");
  });

  it("formats compact cue timestamps with optional hour prefix", () => {
    assert.equal(formatCueTimestamp(0.2), "00:00.2");
    assert.equal(formatCueTimestamp(65.44), "01:05.4");
    assert.equal(formatCueTimestamp(3661.24), "01:01:01.2");
  });
});

describe("sanitizeWebVttText", () => {
  it("escapes WebVTT arrow sequences and HTML-like entities while collapsing newlines", () => {
    const escaped = sanitizeWebVttText("Step 1 --> Step 2\n\nwith <tag> & notes");
    assert.equal(escaped.includes("-->"), false);
    assert.equal(escaped, "Step 1 --&gt; Step 2 with &lt;tag&gt; &amp; notes");
    assert.equal(sanitizeWebVttText("   \n\t  "), "");
  });
});

describe("groupTranscriptWordsToCues and buildWebVttFromTranscript", () => {
  it("returns empty results for empty or whitespace-only transcripts", () => {
    assert.deepEqual(groupTranscriptWordsToCues([]), []);
    assert.equal(buildWebVttFromTranscript([]), "");
    assert.equal(
      buildWebVttFromTranscript([{ word: "   ", start_sec: 0, end_sec: 0.5 }]),
      "",
    );
  });

  it("groups multi-word transcripts into readable cues across punctuation and pauses", () => {
    const words: TranscriptWord[] = [
      { word: "Meet", start_sec: 0.2, end_sec: 0.5 },
      { word: "Solaris", start_sec: 0.55, end_sec: 1.0 },
      { word: "Studio.", start_sec: 1.05, end_sec: 1.5 },
      { word: "Edit", start_sec: 1.8, end_sec: 2.1 },
      { word: "faster", start_sec: 2.15, end_sec: 2.5 },
      { word: "today", start_sec: 4.0, end_sec: 4.4 },
    ];

    const cues = groupTranscriptWordsToCues(words);
    assert.equal(cues.length, 3);
    assert.deepEqual(
      cues.map((c) => ({ startSec: c.startSec, endSec: c.endSec, text: c.text, wordCount: c.wordCount })),
      [
        { startSec: 0.2, endSec: 1.5, text: "Meet Solaris Studio.", wordCount: 3 },
        { startSec: 1.8, endSec: 2.5, text: "Edit faster", wordCount: 2 },
        { startSec: 4.0, endSec: 4.4, text: "today", wordCount: 1 },
      ],
    );

    const vtt = buildWebVttFromCues(cues);
    assert.ok(vtt.startsWith("WEBVTT\n\n"));
    assert.match(vtt, /1\n00:00:00\.200 --> 00:00:01\.500\nMeet Solaris Studio\./);
    assert.match(vtt, /2\n00:00:01\.800 --> 00:00:02\.500\nEdit faster/);
    assert.match(vtt, /3\n00:00:04\.000 --> 00:00:04\.400\ntoday/);
  });

  it("handles invalid, negative, inverted, and out-of-order word timestamps safely", () => {
    const words: TranscriptWord[] = [
      { word: "later", start_sec: 5.0, end_sec: 4.0 }, // inverted end < start
      { word: "bad", start_sec: Number.NaN, end_sec: 1.0 }, // skipped
      { word: "early", start_sec: -1.5, end_sec: -0.5 }, // clamped to 0 with positive fallback
      { word: "same", start_sec: 2.0, end_sec: 2.0 }, // zero-length -> positive fallback
    ];

    const cues = groupTranscriptWordsToCues(words);
    assert.equal(cues.length, 3);
    assert.equal(cues[0].text, "early");
    assert.equal(cues[0].startSec, 0);
    assert.ok(cues[0].endSec > cues[0].startSec);

    assert.equal(cues[1].text, "same");
    assert.equal(cues[1].startSec, 2.0);
    assert.ok(cues[1].endSec > cues[1].startSec);

    assert.equal(cues[2].text, "later");
    assert.equal(cues[2].startSec, 5.0);
    assert.ok(cues[2].endSec > cues[2].startSec);
  });

  it("escapes WebVTT arrow sequences inside generated WebVTT cues", () => {
    const vtt = buildWebVttFromTranscript([
      { word: "A", start_sec: 0, end_sec: 0.4 },
      { word: "-->", start_sec: 0.4, end_sec: 0.8 },
      { word: "B", start_sec: 0.8, end_sec: 1.2 },
    ]);
    const lines = vtt.split("\n");
    const cueTextLine = lines.find((line) => line.startsWith("A "));
    assert.equal(cueTextLine, "A --&gt; B");
  });
});

describe("findActiveCueIndex", () => {
  const cues = [
    { id: "cue-1", startSec: 0.5, endSec: 1.5, text: "First", wordCount: 1 },
    { id: "cue-2", startSec: 3.0, endSec: 4.0, text: "Second", wordCount: 1 },
    { id: "cue-3", startSec: 4.0, endSec: 5.0, text: "Third", wordCount: 1 },
  ];

  it("finds active cue index across boundaries, gaps, and invalid times", () => {
    assert.equal(findActiveCueIndex([], 1.0), -1);
    assert.equal(findActiveCueIndex(cues, -1), -1);
    assert.equal(findActiveCueIndex(cues, Number.NaN), -1);
    assert.equal(findActiveCueIndex(cues, 0.2), -1);
    assert.equal(findActiveCueIndex(cues, 0.5), 0);
    assert.equal(findActiveCueIndex(cues, 1.0), 0);
    assert.equal(findActiveCueIndex(cues, 1.5), 0);
    assert.equal(findActiveCueIndex(cues, 2.2), -1);
    assert.equal(findActiveCueIndex(cues, 3.5), 1);
    assert.equal(findActiveCueIndex(cues, 4.0), 2);
    assert.equal(findActiveCueIndex(cues, 5.0), 2);
    assert.equal(findActiveCueIndex(cues, 5.5), -1);
  });
});
