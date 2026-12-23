import type { ModelCandidate } from "@solaris/engine-client";

export function isOmniModalModel(candidate: ModelCandidate): boolean {
  if (candidate.match_tier) {
    return candidate.match_tier === "best_match";
  }
  const inputs = candidate.input_modalities ?? [];
  return (
    candidate.supports_tools &&
    inputs.includes("video") &&
    inputs.includes("audio") &&
    inputs.includes("image") &&
    inputs.includes("text")
  );
}
