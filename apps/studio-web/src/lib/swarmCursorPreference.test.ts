import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  isReducedMotionPreferred,
  nextSwarmCursorPreference,
  resolveInitialSwarmCursorsEnabled,
  shouldAutoEnableSwarmCursors,
} from "./swarmCursorPreference.ts";

describe("swarmCursorPreference", () => {
  it("enables cursors initially only when swarm is active and reduced motion is off", () => {
    assert.equal(
      resolveInitialSwarmCursorsEnabled({
        isSwarmActive: true,
        prefersReducedMotion: false,
      }),
      true,
    );
    assert.equal(
      resolveInitialSwarmCursorsEnabled({
        isSwarmActive: false,
        prefersReducedMotion: false,
      }),
      false,
    );
  });

  it("suppresses initial cursors when reduced motion is preferred in auto mode", () => {
    assert.equal(
      resolveInitialSwarmCursorsEnabled({
        isSwarmActive: true,
        prefersReducedMotion: true,
        preference: "auto",
      }),
      false,
    );
  });

  it("respects explicit user preference overrides for initial state", () => {
    assert.equal(
      resolveInitialSwarmCursorsEnabled({
        isSwarmActive: true,
        prefersReducedMotion: false,
        preference: "disabled",
      }),
      false,
    );
    assert.equal(
      resolveInitialSwarmCursorsEnabled({
        isSwarmActive: false,
        prefersReducedMotion: true,
        preference: "enabled",
      }),
      true,
    );
  });

  it("auto-enables cursors on new swarm runs only when preference is auto and reduced motion is off", () => {
    assert.equal(
      shouldAutoEnableSwarmCursors({
        preference: "auto",
        prefersReducedMotion: false,
      }),
      true,
    );
    assert.equal(
      shouldAutoEnableSwarmCursors({
        preference: "disabled",
        prefersReducedMotion: false,
      }),
      false,
    );
    assert.equal(
      shouldAutoEnableSwarmCursors({
        preference: "auto",
        prefersReducedMotion: true,
      }),
      false,
    );
    assert.equal(
      shouldAutoEnableSwarmCursors({
        preference: "enabled",
        prefersReducedMotion: false,
      }),
      false,
    );
  });

  it("records explicit user preference when toggling cursors", () => {
    assert.deepEqual(nextSwarmCursorPreference(true), {
      enabled: false,
      preference: "disabled",
    });
    assert.deepEqual(nextSwarmCursorPreference(false), {
      enabled: true,
      preference: "enabled",
    });
  });

  it("returns false safely for isReducedMotionPreferred when window is unavailable", () => {
    assert.equal(isReducedMotionPreferred(), false);
  });
});
