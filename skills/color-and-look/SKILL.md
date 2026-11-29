---
name: color-and-look
description: Applies Log-to-Rec.709 color recovery, Lift/Gamma/Gain balancing, exposure/white-balance correction, skin-tone protection, overlay-contrast hygiene, and .cube 3D LUT blending in Solaris. Use when grading S-Log3/Log-C/V-Log footage, matching B-roll to A-roll, applying a Brand Playbook LUT, or fixing washed-out, dark, or over-saturated frames. Not for audio mixing or GFX styling.
---

# Solaris Color & Look Craft

Solaris renders color grades across the real-time WebGL2 Program Monitor (with half-texel 3D `.cube` LUT sampling, vignette, grain, and canonical look presets) and FFmpeg export (matching `exposure` stops, `brightness`, `contrast`, `saturation`, `temp`, `tint`, 3-way wheels, `.cube` LUT blending, `vignette`, `grain`, and `look_preset`).

## 1. Inspect Real State & Compare Looks (Honest Tool Behavior)

1. Call `color.get_scope_stats` and `brand.get_playbook`.
   - **Important**: `color.get_scope_stats` returns metadata only (`active_grade`, `brand_default_lut`, `log_footage_assets`). It does **not** return numeric waveform/vectorscope pixel histograms.
2. Call `media.get_manifest` to verify `is_log_footage` and `color_space` per clip.
3. Call `color.compare_looks(project_id, time_sec)` when choosing a creative direction to render a side-by-side contact sheet of the 5 canonical hyphenated look presets (`solar-warm`, `teal-orange`, `noir-contrast`, `clean-editorial`, `vintage-film`).
4. Call `preview.capture_frame` on at least 2 representative frames (e.g., primary A-roll face + key B-roll cutaway) to **visually inspect** exposure, shadow floor, highlight roll-off, and skin tones before and after grading.

## 2. Global vs `FX` Clip Grading

- **Standard path (global grade)**: Call `color.set_grade` **omitting both `track_id` and `clip_id`** to update `project.active_grade`.
- **Per-scene `FX` grade clip**: Use `color.place_grade_clip` to place a time-ranged `ClipKind::Grade` adjustment clip on track `fx` (`start_sec`, `duration_sec`, `label`, plus grade parameters including `look_preset`, `vignette`, and `grain`), or call `color.set_grade` with both `track_id: "fx"` and `clip_id` to update an existing `fx` clip.

## 3. Numerical Starting Points (`color.set_grade`)

Always start from disciplined, repeatable numbers—then refine visually via `preview.capture_frame`:

| Scenario | `contrast` | `saturation` | `exposure` | `brightness` | `lift` (`{r,g,b}`) | `gamma` (`{r,g,b}`) | `gain` (`{r,g,b}`) | `lut_intensity` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **Log footage, no LUT** | `1.16–1.24` | `1.14–1.22` | `0.00` to `+0.08` | `0.00` | `{-0.02, -0.02, -0.015}` | `{0.0, 0.0, 0.0}` | `{0.03, 0.03, 0.02}` | `0.0` |
| **Log footage + Brand `.cube` LUT** | `1.04–1.10` | `1.02–1.08` | `0.00` | `0.00` | `{-0.01, -0.01, -0.01}` | `{0.0, 0.0, 0.0}` | `{0.01, 0.01, 0.01}` | **`0.65–0.85`** |
| **Rec.709 footage + Brand LUT** | `1.02–1.06` | `1.00–1.05` | `0.00` | `0.00` | `{0.0, 0.0, 0.0}` | `{0.0, 0.0, 0.0}` | `{0.0, 0.0, 0.0}` | **`0.45–0.70`** |
| **Rec.709 clean editorial polish** | `1.05–1.10` | `1.04–1.10` | `0.00` | `0.00` | `{-0.01, -0.01, -0.008}` | `{0.0, 0.0, 0.0}` | `{0.02, 0.02, 0.01}` | `0.0` |

### Parameter Guardrails
- **`temp` & `tint`**: Keep restrained (`temp` in `[-0.12, +0.15]`, `tint` in `[-0.08, +0.08]`) to correct greenish LEDs or cool daylight without turning skin orange or magenta.
- **`exposure` & `brightness`**: `exposure` (`-1.0` to `+1.0`) scales photographic stops (`2^exposure`); `brightness` (`-0.5` to `+0.5`) shifts the black/luma floor linearly. Adjust in small `±0.05`–`±0.15` steps rather than crushing shadows with `lift` or blowing highlights with `gain`.
- **Brand LUT blending**: Whenever `brand.get_playbook` includes `default_lut`, pass `lut_path` and blend at `0.65–0.85` (never blindly `1.0`, which frequently clips specular highlights and oversaturates skin).
- **Canonical `look_preset`, `vignette`, and `grain`**: Use one of the 5 canonical hyphenated look IDs (`solar-warm`, `teal-orange`, `noir-contrast`, `clean-editorial`, `vintage-film`) or `null` for neutral. Keep `vignette` (`0.0–1.0`, restrained `0.15–0.35`) and `grain` (`0.0–1.0`, restrained `0.05–0.20`) subtle so dark scenes never muddy or shimmer at 360px phone scale.

## 4. Visual Verification & Overlay Contrast Hygiene

1. After `color.set_grade`, call `preview.capture_frame` on the hero face shot and a bright/outdoor cutaway.
2. Check for:
   - **Crushed blacks**: shadow detail turning into muddy solid blocks → raise `lift` toward `0.0` or lower `contrast`.
   - **Clipped highlights / waxy skin**: forehead or sky losing texture → lower `gain`, `exposure`, or `lut_intensity` by `0.10–0.15`.
   - **Unnatural skin cast**: orange/magenta/green shift on faces → nudge `temp` / `tint` back toward `0.0` and dial `saturation` down `0.05`.
   - **Surface contrast under `G1`/`T1` overlays**: Always measure brand marks, captions, and glass cards against the graded footage behind them in both directions (bright highlights wash out white captions; crushed shadows swallow dark cards).
3. If an aggressive grade degrades the image, revert immediately with `project.undo` and apply a smaller adjustment.

## 5. BANNED Color Defaults

- Shipping flat, milky gray `is_log_footage: true` clips with default neutral `1.0` contrast/saturation.
- Slamming `lut_intensity: 1.0` on top of high contrast (`>1.20`) and high saturation (`>1.25`).
- Grading blind without calling `preview.capture_frame` to check real skin tones, highlight roll-off, and overlay legibility.
- Claiming you "read the luma waveform" from `color.get_scope_stats` (only report what you actually inspected in `preview.capture_frame`).
