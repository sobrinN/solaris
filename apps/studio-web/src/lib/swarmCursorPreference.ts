export type SwarmCursorPreference = "auto" | "enabled" | "disabled";

const REDUCED_MOTION_QUERY = "(prefers-reduced-motion: reduce)";

export function isReducedMotionPreferred(): boolean {
  if (
    typeof window === "undefined" ||
    typeof window.matchMedia !== "function"
  ) {
    return false;
  }
  return window.matchMedia(REDUCED_MOTION_QUERY).matches;
}

export function resolveInitialSwarmCursorsEnabled(options: {
  isSwarmActive: boolean;
  prefersReducedMotion: boolean;
  preference?: SwarmCursorPreference;
}): boolean {
  const {
    isSwarmActive,
    prefersReducedMotion,
    preference = "auto",
  } = options;
  if (preference === "enabled") return true;
  if (preference === "disabled") return false;
  if (prefersReducedMotion) return false;
  return isSwarmActive;
}

export function shouldAutoEnableSwarmCursors(options: {
  preference: SwarmCursorPreference;
  prefersReducedMotion: boolean;
}): boolean {
  return options.preference === "auto" && !options.prefersReducedMotion;
}

export function nextSwarmCursorPreference(currentlyEnabled: boolean): {
  enabled: boolean;
  preference: SwarmCursorPreference;
} {
  const nextEnabled = !currentlyEnabled;
  return {
    enabled: nextEnabled,
    preference: nextEnabled ? "enabled" : "disabled",
  };
}
