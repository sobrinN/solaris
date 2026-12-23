export interface ProjectListFetchOptions<T> {
  /**
   * When true, invalidates any older in-flight request before issuing a new one
   * so post-mutation refreshes do not coalesce onto stale pre-mutation responses.
   */
  force?: boolean;
  /**
   * Invoked only when this request is still the latest non-stale request.
   */
  onSuccess?: (items: T[]) => void;
}

export interface ProjectListRefresher<T> {
  /**
   * Executes `fetcher` with single-flight deduplication and stale-response rejection.
   * Returns `null` if the response was superseded by a newer request or invalidation.
   */
  fetch: (
    fetcher: () => Promise<T[]>,
    options?: ProjectListFetchOptions<T>,
  ) => Promise<T[] | null>;
  /**
   * Marks any in-flight request as stale so its eventual response will be ignored.
   */
  invalidate: () => void;
  /**
   * Alias for `invalidate()` used when resetting session/client state.
   */
  reset: () => void;
  /**
   * Returns true while a current (non-invalidated) request is in flight.
   */
  isInFlight: () => boolean;
}

/**
 * Single-flight refresher for `GET /api/v1/projects` that deduplicates
 * overlapping list fetches and ignores stale responses from older requests.
 */
export function createProjectListRefresher<T>(): ProjectListRefresher<T> {
  let requestSeq = 0;
  let appliedSeq = 0;
  let inFlightPromise: Promise<T[] | null> | null = null;
  let inFlightSeq = 0;
  let inFlightCallbacks: Array<(items: T[]) => void> = [];

  const invalidate = (): void => {
    requestSeq += 1;
    inFlightPromise = null;
    inFlightSeq = 0;
    inFlightCallbacks = [];
  };

  const fetch = (
    fetcher: () => Promise<T[]>,
    options?: ProjectListFetchOptions<T>,
  ): Promise<T[] | null> => {
    if (options?.force) {
      invalidate();
    } else if (inFlightPromise !== null) {
      if (options?.onSuccess) {
        inFlightCallbacks.push(options.onSuccess);
      }
      return inFlightPromise;
    }

    const seq = ++requestSeq;
    const callbacks: Array<(items: T[]) => void> = options?.onSuccess
      ? [options.onSuccess]
      : [];
    inFlightSeq = seq;
    inFlightCallbacks = callbacks;

    let rawPromise: Promise<T[]>;
    try {
      rawPromise = Promise.resolve(fetcher());
    } catch (err) {
      rawPromise = Promise.reject(err);
    }

    const promise = rawPromise
      .then((items) => {
        if (seq < requestSeq || seq <= appliedSeq) {
          return null;
        }
        appliedSeq = seq;
        for (const cb of callbacks) {
          cb(items);
        }
        return items;
      })
      .finally(() => {
        if (inFlightSeq === seq) {
          inFlightPromise = null;
          inFlightSeq = 0;
          inFlightCallbacks = [];
        }
      });

    inFlightPromise = promise;
    return promise;
  };

  return {
    fetch,
    invalidate,
    reset: invalidate,
    isInFlight: () => inFlightPromise !== null,
  };
}
