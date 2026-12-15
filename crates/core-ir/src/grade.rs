use std::sync::LazyLock;

use serde::Deserialize;

use crate::model::{ColorGrade, RgbTriplet};

const LOOK_PRESETS_MANIFEST_JSON: &str = include_str!("../data/look_presets.json");

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LookPresetSpec {
    pub id: String,
    pub label: String,
    pub lift: RgbTriplet,
    pub gamma: RgbTriplet,
    pub gain: RgbTriplet,
    pub temp: f64,
    pub tint: f64,
    pub contrast_mul: f64,
    pub saturation_mul: f64,
    pub exposure_delta: f64,
    pub vignette_default: f64,
    pub grain_default: f64,
}

#[derive(Debug, Deserialize)]
struct LookPresetsManifest {
    presets: Vec<LookPresetSpec>,
}

pub static NAMED_LOOK_PRESETS: LazyLock<Vec<LookPresetSpec>> = LazyLock::new(|| {
    serde_json::from_str::<LookPresetsManifest>(LOOK_PRESETS_MANIFEST_JSON)
        .expect("crates/core-ir/data/look_presets.json must be valid JSON")
        .presets
});

pub fn resolve_effective_color_grade(g: &ColorGrade) -> ColorGrade {
    let Some(preset_id) = g.look_preset.as_deref() else {
        return g.clone();
    };
    let Some(spec) = NAMED_LOOK_PRESETS.iter().find(|p| p.id == preset_id) else {
        return g.clone();
    };
    ColorGrade {
        lift: RgbTriplet {
            r: (g.lift.r + spec.lift.r).clamp(-1.0, 1.0),
            g: (g.lift.g + spec.lift.g).clamp(-1.0, 1.0),
            b: (g.lift.b + spec.lift.b).clamp(-1.0, 1.0),
        },
        gamma: RgbTriplet {
            r: (g.gamma.r + spec.gamma.r).clamp(-1.0, 1.0),
            g: (g.gamma.g + spec.gamma.g).clamp(-1.0, 1.0),
            b: (g.gamma.b + spec.gamma.b).clamp(-1.0, 1.0),
        },
        gain: RgbTriplet {
            r: (g.gain.r + spec.gain.r).clamp(-1.0, 1.0),
            g: (g.gain.g + spec.gain.g).clamp(-1.0, 1.0),
            b: (g.gain.b + spec.gain.b).clamp(-1.0, 1.0),
        },
        temp: (g.temp + spec.temp).clamp(-5.0, 5.0),
        tint: (g.tint + spec.tint).clamp(-5.0, 5.0),
        contrast: (g.contrast * spec.contrast_mul).clamp(0.4, 2.0),
        saturation: (g.saturation * spec.saturation_mul).clamp(0.0, 3.0),
        exposure: (g.exposure + spec.exposure_delta).clamp(-3.0, 3.0),
        brightness: g.brightness,
        lut_path: g.lut_path.clone(),
        lut_intensity: g.lut_intensity,
        vignette: if g.vignette.is_finite() && g.vignette > 0.001 {
            g.vignette.clamp(0.0, 1.0)
        } else {
            spec.vignette_default
        },
        grain: if g.grain.is_finite() && g.grain > 0.001 {
            g.grain.clamp(0.0, 1.0)
        } else {
            spec.grain_default
        },
        look_preset: g.look_preset.clone(),
    }
}

/// Composes an active FX adjustment-layer grade on top of a project's base grade.
/// Resolves both `base` and `fx` `look_preset` defaults first, combines channels,
/// clamps `vignette` and `grain` to `[0.0, 1.0]`, clears `look_preset` so downstream
/// `resolve_effective_color_grade` is idempotent, and applies non-empty `fx.lut_path` overrides.
pub fn compose_effective_grade(base: &ColorGrade, fx: &ColorGrade) -> ColorGrade {
    let eff_base = resolve_effective_color_grade(base);
    let eff_fx = resolve_effective_color_grade(fx);
    let mut effective_grade = eff_base;
    effective_grade.lift.r += eff_fx.lift.r;
    effective_grade.lift.g += eff_fx.lift.g;
    effective_grade.lift.b += eff_fx.lift.b;
    effective_grade.gamma.r += eff_fx.gamma.r;
    effective_grade.gamma.g += eff_fx.gamma.g;
    effective_grade.gamma.b += eff_fx.gamma.b;
    effective_grade.gain.r += eff_fx.gain.r;
    effective_grade.gain.g += eff_fx.gain.g;
    effective_grade.gain.b += eff_fx.gain.b;
    effective_grade.temp += eff_fx.temp;
    effective_grade.tint += eff_fx.tint;
    effective_grade.contrast *= eff_fx.contrast;
    effective_grade.saturation *= eff_fx.saturation;
    effective_grade.exposure += eff_fx.exposure;
    effective_grade.brightness += eff_fx.brightness;
    effective_grade.vignette = (effective_grade.vignette + eff_fx.vignette).clamp(0.0, 1.0);
    effective_grade.grain = (effective_grade.grain + eff_fx.grain).clamp(0.0, 1.0);
    effective_grade.look_preset = None;
    if eff_fx
        .lut_path
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        effective_grade.lut_path = eff_fx.lut_path;
        effective_grade.lut_intensity = eff_fx.lut_intensity;
    }
    effective_grade
}

#[cfg(test)]
mod tests {
    use super::*;

    const PARITY_FIXTURES_JSON: &str = include_str!("../data/grade_parity_fixtures.json");

    #[derive(Debug, Deserialize)]
    struct ParityFixtures {
        resolve_cases: Vec<ResolveCase>,
        compose_cases: Vec<ComposeCase>,
    }

    #[derive(Debug, Deserialize)]
    struct ResolveCase {
        name: String,
        input: ColorGrade,
        expected: ColorGrade,
    }

    #[derive(Debug, Deserialize)]
    struct ComposeCase {
        name: String,
        base: ColorGrade,
        fx: ColorGrade,
        expected: ColorGrade,
    }

    fn assert_f64_close(case: &str, field: &str, actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 1e-9,
            "[{case}] field `{field}` mismatch: actual={actual}, expected={expected}"
        );
    }

    fn assert_grade_close(case: &str, actual: &ColorGrade, expected: &ColorGrade) {
        assert_f64_close(case, "lift.r", actual.lift.r, expected.lift.r);
        assert_f64_close(case, "lift.g", actual.lift.g, expected.lift.g);
        assert_f64_close(case, "lift.b", actual.lift.b, expected.lift.b);
        assert_f64_close(case, "gamma.r", actual.gamma.r, expected.gamma.r);
        assert_f64_close(case, "gamma.g", actual.gamma.g, expected.gamma.g);
        assert_f64_close(case, "gamma.b", actual.gamma.b, expected.gamma.b);
        assert_f64_close(case, "gain.r", actual.gain.r, expected.gain.r);
        assert_f64_close(case, "gain.g", actual.gain.g, expected.gain.g);
        assert_f64_close(case, "gain.b", actual.gain.b, expected.gain.b);
        assert_f64_close(case, "temp", actual.temp, expected.temp);
        assert_f64_close(case, "tint", actual.tint, expected.tint);
        assert_f64_close(case, "contrast", actual.contrast, expected.contrast);
        assert_f64_close(case, "saturation", actual.saturation, expected.saturation);
        assert_f64_close(case, "exposure", actual.exposure, expected.exposure);
        assert_f64_close(case, "brightness", actual.brightness, expected.brightness);
        assert_eq!(
            actual.lut_path, expected.lut_path,
            "[{case}] field `lut_path` mismatch"
        );
        assert_f64_close(
            case,
            "lut_intensity",
            actual.lut_intensity,
            expected.lut_intensity,
        );
        assert_f64_close(case, "vignette", actual.vignette, expected.vignette);
        assert_f64_close(case, "grain", actual.grain, expected.grain);
        assert_eq!(
            actual.look_preset, expected.look_preset,
            "[{case}] field `look_preset` mismatch"
        );
    }

    #[test]
    fn loads_canonical_named_look_presets_from_json() {
        let ids: Vec<&str> = NAMED_LOOK_PRESETS.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "solar-warm",
                "teal-orange",
                "noir-contrast",
                "clean-editorial",
                "vintage-film",
            ]
        );
    }

    #[test]
    fn shared_golden_parity_fixtures() {
        let fixtures: ParityFixtures =
            serde_json::from_str(PARITY_FIXTURES_JSON).expect("valid parity fixtures JSON");

        assert!(
            !fixtures.resolve_cases.is_empty(),
            "resolve_cases must not be empty"
        );
        assert!(
            !fixtures.compose_cases.is_empty(),
            "compose_cases must not be empty"
        );

        for case in &fixtures.resolve_cases {
            let actual = resolve_effective_color_grade(&case.input);
            assert_grade_close(&case.name, &actual, &case.expected);
        }

        for case in &fixtures.compose_cases {
            let actual = compose_effective_grade(&case.base, &case.fx);
            assert_grade_close(&case.name, &actual, &case.expected);
            assert_eq!(
                resolve_effective_color_grade(&actual),
                actual,
                "[{}] composed grade must be idempotent under resolve_effective_color_grade",
                case.name
            );
        }
    }
}
