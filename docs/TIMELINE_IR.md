# Canonical Timeline IR Specification

`crates/core-ir` is the single source of truth for Solaris project state, timeline edits, undo/redo history, and real-time multi-agent synchronization.

---

## 1. Project & Canvas

```rust
Project {
  id: String,                    // UUID
  name: String,
  prompt: String,                // User's directing brief from PreEditorChat
  created_at: DateTime<Utc>,
  updated_at: DateTime<Utc>,
  revision: u64,                 // Monotonically incremented on every committed op / undo / redo
  canvas: CanvasConfig,          // width, height, fps_num, fps_den, aspect_preset
  brand_playbook_id: String,     // Active BrandPlaybook ID
  media_pool: Vec<MediaAsset>,   // Probed + analyzed source assets (includes has_audio, peaks, silences, LUFS)
  tracks: Vec<Track>,            // 8 canonical semantic tracks (T2..A2)
  active_grade: ColorGrade,      // Master / FX grade baseline
  activity_log: Vec<OpLogEntry>, // Append-only capped operation history (max 200)
}
```

### Default Aspect Presets
- `Vertical9x16`: `1080 × 1920` @ `30/1` fps (default for Shorts / Reels / TikTok)
- `Landscape16x9`: `1920 × 1080` @ `30/1` fps (default for Explainers / YouTube)
- `Square1x1`: `1080 × 1080` @ `30/1` fps

---

## 2. The 8 Semantic Tracks

Every new `Project` initializes 8 ordered tracks matching professional short-form & explainer workflows (legacy 7-track project JSONs are backfilled automatically on load via `Project::ensure_canonical_tracks()`):

1. `T2` (`TrackKind::Text`) — `TEXT` / `titles`: Editorial kinetic HTML/GSAP titles and secondary text overlays composited above `T1` and `G1`.
2. `T1` (`TrackKind::Text`) — `TEXT` / `captions`: Word-synced kinetic captions.
3. `G1` (`TrackKind::Gfx`) — `GFX` / `overlays`: Saved or inline HTML/GSAP motion graphic components.
4. `V2` (`TrackKind::BRoll`) — `B-ROLL` / `inserts`: Video inserts and Ken Burns animated stills.
5. `V1` (`TrackKind::ARoll`) — `A-ROLL` / `primary`: Primary speaker spine, breath/silence trims, punch-in zooms.
6. `FX` (`TrackKind::Grade`) — `GRADE` / `adjustment`: Adjustment clips carrying Lift/Gamma/Gain & `.cube` LUTs.
7. `A1` (`TrackKind::Voice`) — `VOICE` / `dialog`: Primary voiceover / dialog waveform & LUFS target.
8. `A2` (`TrackKind::Music`) — `MUSIC` / `beat + sfx`: Background music bed (with sidechain ducking) + SFX hits.

---

## 3. Concurrency & Track-Level Locks

To let parallel specialist agents (`director`, `razor`, `b_roll`, `grade`, `caps`, `gfx`, `mix`, `inspector`, `mcp_external`) edit or inspect simultaneously without corrupting timeline indices:
- `ProjectEngine` maintains `track_locks: HashMap<String, TrackLock>` (`holder_agent_id`, `role`, `acquired_at`, 300s TTL) exposed via `POST/DELETE /api/v1/projects/{id}/locks/{track_id}`.
- When a track has `track.locked == true` in the IR, all clip/grade/audio mutations on that track are rejected (until unlocked via `SetTrackFlags`).
- When a track is locked by agent `A` in `track_locks`, any `TimelineCommand` targeting that track from agent `B` (except `AgentRole::User` override or matching `holder_agent_id`) is cleanly rejected with `CoreError::TrackLocked`.
- Commands operating on `media_pool` or global `active_grade` do not block unrelated tracks, and `UpdateMediaIntelligence` is excluded from `undo_stack`/`redo_stack`.

---

## 4. Atomic `TimelineCommand` Catalog

| Command | Target Anchor (`ui_anchor`) | Behavior |
| --- | --- | --- |
| `AddMedia` | `media.pool` | Registers a `MediaAsset` in `project.media_pool` |
| `RemoveMedia` | `media.pool` | Removes a `MediaAsset` from `project.media_pool` |
| `UpdateMediaRole` | `media.pool.<id>` | Updates a media asset's `role_hint` (`a_roll`, `b_roll`, `voice`, `music`, `sfx`, `still`) |
| `UpdateMediaIntelligence` | `media.pool.<id>` | Attaches probed metadata, peaks, silences, LUFS, `bpm`/`bpm_confidence`/`downbeats_sec`, `energy_sections`, `sfx_peak_onset_sec`/`sfx_tail_decay_sec`, `scene_cuts`, `default_reframe`, `transcript`, and proxy path (non-undoable) |
| `PlaceClip` | `timeline.track.<code_lower>` | Places a `Clip` onto a track (validates finite `duration_sec > 0` & unique ID) |
| `SplitClip` | `timeline.clip.<id>` | Splits a clip at `split_at_timeline_sec` using caller-supplied `right_clip_id` (deterministic redo & selection), scaling `right_source_in` by `playback_rate` and partitioning `CaptionWord`s |
| `TrimClip` | `timeline.clip.<id>` | Adjusts `start_sec`, `duration_sec`, and/or `source_in_sec` |
| `DeleteClip` | `timeline.track.<code_lower>` | Removes a clip by ID |
| `UpdateClipTransform` | `program.stage` | Updates `x`, `y`, `scale`, `rotation_deg`, `opacity`, or `smart_reframe` box |
| `SetClipTransition` | `timeline.clip.<id>` | Sets or clears `transition_in` (`TransitionSpec`: `kind`, `duration_sec`) for native FFmpeg `xfade`/`acrossfade` |
| `SetClipSpeed` | `timeline.clip.<id>` | Sets or clears `playback_rate` (`0.25–4.0`) and `speed_ramp` (`Uniform`, `EaseIn`, `EaseOut`, `Pulse`) |
| `SetColorGrade` | `color.inspector` | Updates master `active_grade` or clip-scoped `ClipKind::Grade` Lift/Gamma/Gain, temp/tint/contrast/sat/exp/brightness, `.cube` LUT (`lut_path`, `lut_intensity`), `vignette`, `grain`, and `look_preset` |
| `UpdateCaptionClip` | `captions.inspector` | Updates caption words, preset (`NeonGlow`, `MonoCaps`, `Karaoke`, `Minimal`, `EditorialSerif`), font, color on `T1`/`T2` (used by `captions.update_clip`) |
| `PlaceGfx` | `timeline.track.g1` | Instantiates a saved `SavedCodeAsset` (with typed JSON props) or inline HTML/GSAP onto `G1` or `T2` (including optional `motion_assertions`) |
| `UpdateGfxProps` | `program.stage` | Updates typed JSON props on an existing `G1` GFX clip |
| `SetAudioSettings` | `audio.mixer` | Updates `gain_db`, `ducking_enabled`, `duck_target_db`, fades, `carve_against_voice`, `highpass_hz`, `presence_db`, and `compress` |
| `SetTrackFlags` | `timeline.track.<code_lower>` | Toggles `muted`, `solo`, `locked` |
| `SetBrandPlaybook` | `brand.playbook` | Switches active `brand_playbook_id` |
| `SetCanvas` | `program.stage` | Switches project `CanvasConfig` (`width`, `height`, `fps_num`, `fps_den`, `aspect_preset`) |
| `Batch` | `timeline` | Atomic group command (`commands`, optional `summary`). Snapshot-rolled back if any sub-command fails, checks track locks per sub-command, rejects nested `Batch` and `UpdateMediaIntelligence`, max 256 sub-commands, recorded as **one undo step** (also powers `gfx.update_clip` in-place edits and Studio multi-selection actions) |

### Extended IR Value Types

- **`TransitionSpec`**: `{ kind: "crossfade" | "wipe_left" | "wipe_right" | "dip_black" | "zoom_in", duration_sec: f64 }` on `Clip.transition_in`.
- **`SpeedRampPreset`**: `"uniform" | "ease_in" | "ease_out" | "pulse"` paired with `Clip.playback_rate: Option<f64>` (`0.25..=4.0`).
- **`ColorGrade` Looks & Film FX**: `look_preset: Option<String>` with 5 canonical hyphenated presets (`"solar-warm"`, `"teal-orange"`, `"noir-contrast"`, `"clean-editorial"`, `"vintage-film"`), plus `vignette: f64` (`0.0..=1.0`) and `grain: f64` (`0.0..=1.0`).
- **`AudioSettings` Carving & FX**: `carve_against_voice: bool` (2.8 kHz spectral dip during active voiceover), `highpass_hz: Option<f64>`, `presence_db: Option<f64>` (3 kHz boost/cut), and `compress: bool`.
- **`MotionAssertion`**: `{ selector: String, min_opacity: Option<f64>, visible_at_sec: Option<f64>, no_overflow: bool }` on `GfxInstance.motion_assertions`, evaluated during Chromium CDP QA audits.

---

## 5. Real-Time `EngineEvent` Bus

Every committed command broadcasts an `EngineEventEnvelope` over `/api/v1/ws`:
- `OpCommitted`: `{ project_id, revision, agent_id, role, command_kind, summary, ui_anchor, project }`
- `ProjectReset`: `{ project_id, revision, reason, project }` (emitted on Undo/Redo)
- `MediaAnalyzed`: `{ project_id, media_id, intelligence }`
- `TrackLockChanged`: `{ project_id, track_id, holder_agent_id, role }`
- `CursorPulse`: `{ project_id, agent_id, role, ui_anchor, label }` (allows external MCP clients or swarm workers to show live inspection focus even before committing an op)
- `ExportProgress`: `{ project_id, job }` (queued, rendering_gfx, compositing, completed, failed)
- `SwarmProgress`: `{ project_id, run }` (live multi-agent Swarm status snapshots: stage transitions, active specialist roles including `inspector`, fallback flag, `refinement_summary`, and round-by-round `qa_report` updates toward the `>= 80/100` gate)
- `PlayheadSeek`: `{ project_id, time_sec, agent_id, role }` (broadcast when an agent—such as `inspector-01` scrubbing frames during QA—or MCP client runs `preview.seek` so Studio Web syncs the playhead and animates the cursor in real time)
- `AssetsChanged`: `{ action, asset_id }` (broadcast when backend GFX starter/pack assets are saved, deleted, restored, or imported over the REST/MCP API)
