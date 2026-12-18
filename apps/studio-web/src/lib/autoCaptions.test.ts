import { test } from "node:test";
import { deepStrictEqual, ok, rejects, strictEqual } from "node:assert/strict";
import { performance } from "node:perf_hooks";
import {
  AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY,
  transcribeAutoCaptionTargets,
  type TranscribableAutoCaptionTarget,
} from "./autoCaptions.ts";

function makeTarget(id: string, transcriptLength = 0): TranscribableAutoCaptionTarget {
  return {
    id,
    intelligence: {
      transcript: Array.from({ length: transcriptLength }, (_, idx) => ({
        word: `w${idx}`,
      })),
    },
  };
}

function delay(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

test("transcribeAutoCaptionTargets runs N=6 untranscribed targets with peak concurrency 3", async () => {
  const targets = Array.from({ length: 6 }, (_, i) => makeTarget(`m${i + 1}`));
  let active = 0;
  let peak = 0;
  const started: string[] = [];
  const finished: string[] = [];

  const result = await transcribeAutoCaptionTargets({
    targets,
    onStart: (target) => {
      started.push(target.id);
    },
    onFinish: (target) => {
      finished.push(target.id);
    },
    transcribe: async () => {
      active += 1;
      peak = Math.max(peak, active);
      await delay(20);
      active -= 1;
      return { word_count: 5 };
    },
  });

  strictEqual(AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY, 3);
  strictEqual(peak, 3);
  strictEqual(active, 0);
  strictEqual(result.hasTranscript, true);
  strictEqual(result.cancelled, false);
  strictEqual(result.transcribedCount, 6);
  strictEqual(started.length, 6);
  deepStrictEqual([...finished].sort(), [...started].sort());
});

test("transcribeAutoCaptionTargets skips pre-transcribed targets and preserves hasTranscript", async () => {
  const targets = [
    makeTarget("pre-1", 4),
    makeTarget("silent-1", 0),
    makeTarget("silent-2", 0),
  ];
  const transcribedIds: string[] = [];

  const result = await transcribeAutoCaptionTargets({
    targets,
    transcribe: async (target) => {
      transcribedIds.push(target.id);
      return { word_count: 0 };
    },
  });

  deepStrictEqual(transcribedIds, ["silent-1", "silent-2"]);
  strictEqual(result.hasTranscript, true);
  strictEqual(result.cancelled, false);
  strictEqual(result.transcribedCount, 2);

  // All untranscribed and silent -> hasTranscript stays false
  const silentOnly = await transcribeAutoCaptionTargets({
    targets: [makeTarget("s1", 0), makeTarget("s2", 0)],
    transcribe: async () => ({ word_count: 0 }),
  });
  strictEqual(silentOnly.hasTranscript, false);
  strictEqual(silentOnly.transcribedCount, 2);
});

test("transcribeAutoCaptionTargets stops dispatching on error, settles in-flight workers, and invokes onFinish for every started item", async () => {
  const targets = Array.from({ length: 6 }, (_, i) => makeTarget(`m${i + 1}`));
  const started: string[] = [];
  const finished: string[] = [];
  let inFlightAtRejection = -1;
  let active = 0;

  const boom = new Error("STT failure on m2");

  await rejects(
    () =>
      transcribeAutoCaptionTargets({
        targets,
        onStart: (target) => {
          started.push(target.id);
        },
        onFinish: (target) => {
          finished.push(target.id);
        },
        transcribe: async (target) => {
          active += 1;
          try {
            if (target.id === "m2") {
              await delay(10);
              throw boom;
            }
            await delay(35);
            return { word_count: 3 };
          } finally {
            active -= 1;
          }
        },
      }),
    (err: unknown) => {
      inFlightAtRejection = active;
      return err === boom;
    },
  );

  // Only the initial 3 workers should have started; queued m4..m6 must not be dispatched.
  deepStrictEqual(started, ["m1", "m2", "m3"]);
  // All active workers must have settled and run onFinish before rethrowing.
  strictEqual(inFlightAtRejection, 0);
  strictEqual(active, 0);
  deepStrictEqual([...finished].sort(), [...started].sort());
});

test("transcribeAutoCaptionTargets stops dispatching queued items on cancellation and finishes started items", async () => {
  const targets = Array.from({ length: 6 }, (_, i) => makeTarget(`m${i + 1}`));
  const started: string[] = [];
  const finished: string[] = [];
  let cancelled = false;

  const result = await transcribeAutoCaptionTargets({
    targets,
    shouldCancel: () => cancelled,
    onStart: (target) => {
      started.push(target.id);
    },
    onFinish: (target) => {
      finished.push(target.id);
    },
    transcribe: async (target) => {
      if (target.id === "m1") {
        await delay(10);
        cancelled = true;
      } else {
        await delay(25);
      }
      return { word_count: 4 };
    },
  });

  deepStrictEqual(started, ["m1", "m2", "m3"]);
  deepStrictEqual([...finished].sort(), [...started].sort());
  strictEqual(result.cancelled, true);
  strictEqual(result.transcribedCount, 3);
});

test("benchmark: bounded worker pool (concurrency=3) completes N=6 x 50ms near 100ms vs 300ms serial baseline", async () => {
  const targets = Array.from({ length: 6 }, (_, i) => makeTarget(`clip-${i + 1}`));
  const sttLatencyMs = 50;

  const serialStart = performance.now();
  const serialResult = await transcribeAutoCaptionTargets({
    targets,
    concurrency: 1,
    transcribe: async () => {
      await delay(sttLatencyMs);
      return { word_count: 10 };
    },
  });
  const serialElapsedMs = performance.now() - serialStart;

  let active = 0;
  let peak = 0;
  const parallelStart = performance.now();
  const parallelResult = await transcribeAutoCaptionTargets({
    targets,
    concurrency: AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY,
    transcribe: async () => {
      active += 1;
      peak = Math.max(peak, active);
      await delay(sttLatencyMs);
      active -= 1;
      return { word_count: 10 };
    },
  });
  const parallelElapsedMs = performance.now() - parallelStart;

  strictEqual(serialResult.transcribedCount, 6);
  strictEqual(parallelResult.transcribedCount, 6);
  strictEqual(peak, AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY);

  // Serial baseline: 6 * 50ms = 300ms. Bounded pool: ceil(6 / 3) * 50ms = 100ms.
  ok(
    serialElapsedMs >= 270,
    `expected serial baseline >= 270ms, got ${serialElapsedMs.toFixed(1)}ms`,
  );
  ok(
    parallelElapsedMs < 200,
    `expected parallel runtime < 200ms (near 100ms), got ${parallelElapsedMs.toFixed(1)}ms`,
  );
  ok(
    serialElapsedMs / parallelElapsedMs >= 2.0,
    `expected >= 2.0x speedup, got serial=${serialElapsedMs.toFixed(1)}ms parallel=${parallelElapsedMs.toFixed(1)}ms`,
  );
});
