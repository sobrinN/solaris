export const AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY = 3;

export interface TranscribableAutoCaptionTarget {
  id: string;
  intelligence: {
    transcript: readonly unknown[];
  };
}

export interface AutoCaptionTranscribeResult {
  word_count: number;
}

export interface TranscribeAutoCaptionTargetsOptions<
  T extends TranscribableAutoCaptionTarget,
> {
  targets: readonly T[];
  transcribe: (target: T) => Promise<AutoCaptionTranscribeResult>;
  concurrency?: number;
  shouldCancel?: () => boolean;
  onStart?: (target: T) => void;
  onFinish?: (target: T) => void;
}

export interface TranscribeAutoCaptionTargetsResult {
  hasTranscript: boolean;
  cancelled: boolean;
  transcribedCount: number;
}

/**
 * Transcribes untranscribed auto-caption targets using a bounded worker pool.
 *
 * Targets that already have transcript words are skipped and mark
 * `hasTranscript = true` before workers launch. On error or cancellation,
 * workers stop pulling queued items and wait for in-flight requests to settle
 * (running `onFinish` for every started target) before returning or rethrowing
 * the first error.
 */
export async function transcribeAutoCaptionTargets<
  T extends TranscribableAutoCaptionTarget,
>({
  targets,
  transcribe,
  concurrency = AUTO_CAPTIONS_TRANSCRIBE_CONCURRENCY,
  shouldCancel,
  onStart,
  onFinish,
}: TranscribeAutoCaptionTargetsOptions<T>): Promise<TranscribeAutoCaptionTargetsResult> {
  let hasTranscript = false;
  const pending: T[] = [];

  for (const target of targets) {
    if (target.intelligence.transcript.length > 0) {
      hasTranscript = true;
    } else {
      pending.push(target);
    }
  }

  if (pending.length === 0) {
    return {
      hasTranscript,
      cancelled: shouldCancel?.() ?? false,
      transcribedCount: 0,
    };
  }

  const workerLimit = Math.max(1, Math.floor(concurrency));
  const workerCount = Math.min(workerLimit, pending.length);

  let nextIndex = 0;
  let hasError = false;
  let firstError: unknown = null;
  let cancelled = false;
  let transcribedCount = 0;

  const runWorker = async (): Promise<void> => {
    while (true) {
      if (hasError) return;
      if (shouldCancel?.()) {
        cancelled = true;
        return;
      }

      const index = nextIndex++;
      if (index >= pending.length) return;

      const target = pending[index];
      onStart?.(target);
      try {
        const result = await transcribe(target);
        transcribedCount += 1;
        if (result.word_count > 0) {
          hasTranscript = true;
        }
      } catch (err) {
        if (!hasError) {
          hasError = true;
          firstError = err;
        }
        return;
      } finally {
        onFinish?.(target);
      }
    }
  };

  try {
    await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
  } finally {
    // All active workers have settled and executed their own `finally` blocks.
  }

  if (hasError) {
    throw firstError;
  }

  if (shouldCancel?.()) {
    cancelled = true;
  }

  return {
    hasTranscript,
    cancelled,
    transcribedCount,
  };
}
