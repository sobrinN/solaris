import type { Track } from "@solaris/engine-client";
import {
  buildTargetTrackOptions,
  type AudioTargetTrack,
  type TargetMediaGroup,
  type TargetTrackState,
  type VideoTargetTrack,
} from "../../lib/targetTracks";
import { SolarSelect } from "../ui/SolarSelect";

export interface TargetTrackSelectProps {
  tracks: Track[];
  group: TargetMediaGroup;
  targetTracks: TargetTrackState;
  onTargetTrackChange: (
    group: TargetMediaGroup,
    value: VideoTargetTrack | AudioTargetTrack,
  ) => void;
  ariaLabel?: string;
  className?: string;
  wrapperClassName?: string;
}

export function TargetTrackSelect({
  tracks,
  group,
  targetTracks,
  onTargetTrackChange,
  ariaLabel,
  className = "",
  wrapperClassName = "",
}: TargetTrackSelectProps) {
  const value = targetTracks[group];
  const isExplicit = value !== "auto";
  const options = buildTargetTrackOptions(tracks, group, {
    prefix: "Target: ",
  });
  const defaultAriaLabel =
    group === "audio" ? "Audio target track" : "Video target track";

  return (
    <SolarSelect
      variant="pill"
      aria-label={ariaLabel ?? defaultAriaLabel}
      value={value}
      onChange={(e) =>
        onTargetTrackChange(
          group,
          e.target.value as VideoTargetTrack | AudioTargetTrack,
        )
      }
      wrapperClassName={`min-w-0 max-w-full ${wrapperClassName}`.trim()}
      className={`!min-h-6 min-w-0 max-w-full !py-0.5 !pl-2.5 !pr-6 !text-2xs leading-tight font-medium ${
        isExplicit
          ? "!border-amarelo-ideias/55 !bg-amarelo-ideias/12 !text-amarelo-ideias hover:!border-amarelo-ideias/80"
          : "!bg-void/70 !text-areia/80"
      } ${className}`.trim()}
    >
      {options.map((opt) => (
        <option key={opt.value} value={opt.value} disabled={opt.disabled}>
          {opt.label}
        </option>
      ))}
    </SolarSelect>
  );
}
