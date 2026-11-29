use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use solaris_core_ir::model::AudioEnergySection;
use solaris_core_ir::{MediaIntelligenceManifest, MediaKind, SmartReframeBox, TimeSpan};

use crate::error::MediaError;
use crate::ffmpeg::MediaToolchain;
use crate::probe::probe_media;

const MAX_WAVEFORM_SAMPLES: usize = 7_200_000; // 30 minutes @ 4 kHz
const WAVEFORM_SAMPLE_RATE: f64 = 4000.0;

pub fn probe_and_analyze_fast(
    toolchain: &MediaToolchain,
    path: &Path,
    kind: MediaKind,
) -> MediaIntelligenceManifest {
    let mut manifest = MediaIntelligenceManifest::default();

    let probe = match probe_media(toolchain, path) {
        Ok(p) => p,
        Err(err) => {
            manifest.analysis_error = Some(err.to_string());
            return manifest;
        }
    };

    manifest.analyzed = true;
    manifest.duration_sec = probe.duration_sec;
    manifest.width = probe.width;
    manifest.height = probe.height;
    manifest.fps = probe.fps;
    manifest.codec = probe.codec;
    manifest.color_space = probe.color_space;
    manifest.is_log_footage = probe.is_log_footage;
    manifest.has_audio = probe.has_audio;
    manifest.default_reframe = estimate_default_reframe(probe.width, probe.height);

    if probe.has_audio || kind == MediaKind::Audio {
        if let Ok(audio_intel) = extract_audio_intelligence(toolchain, path, 96) {
            manifest.waveform_peaks = audio_intel.waveform_peaks;
            manifest.beats = audio_intel.beats;
            manifest.bpm = audio_intel.bpm;
            manifest.bpm_confidence = audio_intel.bpm_confidence;
            manifest.downbeats_sec = audio_intel.downbeats_sec;
            manifest.energy_sections = audio_intel.energy_sections;
            manifest.sfx_peak_onset_sec = audio_intel.sfx_peak_onset_sec;
            manifest.sfx_tail_decay_sec = audio_intel.sfx_tail_decay_sec;
        }
        let dur_opt = (probe.duration_sec > 0.0).then_some(probe.duration_sec);
        if let Ok((silences, lufs)) =
            analyze_silences_and_loudness(toolchain, path, -35.0, 0.25, dur_opt)
        {
            manifest.silences = silences;
            manifest.integrated_lufs = lufs;
        }
    }

    if kind == MediaKind::Video
        && probe.duration_sec > 0.5
        && let Ok(cuts) = detect_scene_cuts(toolchain, path, 12.0)
    {
        manifest.scene_cuts = cuts;
    }

    manifest
}

/// Estimates a default 9:16 subject-centered smart reframe crop for landscape visual media.
pub fn estimate_default_reframe(
    width: Option<u32>,
    height: Option<u32>,
) -> Option<SmartReframeBox> {
    let (w, h) = (width? as f64, height? as f64);
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let aspect = w / h;
    let target_9x16 = 9.0 / 16.0;
    if aspect <= target_9x16 + 0.05 {
        return Some(SmartReframeBox {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
        });
    }
    let crop_w = (target_9x16 / aspect).clamp(0.2, 1.0);
    let crop_x = ((1.0 - crop_w) * 0.5).clamp(0.0, 1.0 - crop_w);
    Some(SmartReframeBox {
        x: (crop_x * 10000.0).round() / 10000.0,
        y: 0.0,
        width: (crop_w * 10000.0).round() / 10000.0,
        height: 1.0,
    })
}

pub fn analyze_media_file(
    toolchain: &MediaToolchain,
    path: &Path,
    kind: MediaKind,
    proxy_output_path: Option<&Path>,
) -> MediaIntelligenceManifest {
    let mut manifest = probe_and_analyze_fast(toolchain, path, kind);
    if !manifest.analyzed {
        return manifest;
    }

    if kind == MediaKind::Video
        && let Some(proxy_out) = proxy_output_path
        && generate_proxy(toolchain, path, proxy_out, 720).is_ok()
    {
        manifest.proxy_path = Some(proxy_out.to_string_lossy().to_string());
    }

    manifest
}

pub fn detect_scene_cuts(
    toolchain: &MediaToolchain,
    path: &Path,
    threshold: f64,
) -> Result<Vec<f64>, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let clamped_t = threshold.clamp(3.0, 60.0);
    let filter = format!("scale=320:-2,scdet=t={clamped_t:.1},metadata=print:key=lavfi.scd.time");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-an", "-i"])
        .arg(path)
        .args(["-vf", &filter, "-f", "null", "-"])
        .output()?;

    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(stderr.to_string()));
    }
    Ok(parse_scdet_stderr(&stderr))
}

pub fn parse_scdet_stderr(stderr: &str) -> Vec<f64> {
    let mut cuts: Vec<f64> = Vec::new();
    for line in stderr.lines() {
        if let Some(pos) = line.find("lavfi.scd.time=") {
            let val = line[pos + "lavfi.scd.time=".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(t) = token.parse::<f64>()
                && t.is_finite()
                && t > 0.05
                && cuts.last().is_none_or(|&prev| (t - prev).abs() >= 0.25)
            {
                cuts.push((t * 1000.0).round() / 1000.0);
            }
        }
    }
    cuts
}

pub fn analyze_silences_and_loudness(
    toolchain: &MediaToolchain,
    path: &Path,
    noise_db: f64,
    min_duration_sec: f64,
    total_duration_sec: Option<f64>,
) -> Result<(Vec<TimeSpan>, Option<f64>), MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let filter =
        format!("silencedetect=n={noise_db}dB:d={min_duration_sec},ebur128=framelog=verbose");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-vn", "-i"])
        .arg(path)
        .args(["-af", &filter, "-f", "null", "-"])
        .output()?;

    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(stderr.to_string()));
    }

    let silences = parse_silencedetect_stderr_with_duration(&stderr, total_duration_sec);
    let lufs = parse_ebur128_integrated_lufs(&stderr);
    Ok((silences, lufs))
}

pub fn detect_silences(
    toolchain: &MediaToolchain,
    path: &Path,
    noise_db: f64,
    min_duration_sec: f64,
) -> Result<Vec<TimeSpan>, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let probed_duration = probe_media(toolchain, path)
        .ok()
        .map(|p| p.duration_sec)
        .filter(|&d| d.is_finite() && d > 0.0);

    let filter = format!("silencedetect=n={noise_db}dB:d={min_duration_sec}");
    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-vn", "-i"])
        .arg(path)
        .args(["-af", &filter, "-f", "null", "-"])
        .output()?;

    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(stderr.to_string()));
    }
    Ok(parse_silencedetect_stderr_with_duration(
        &stderr,
        probed_duration,
    ))
}

pub fn parse_silencedetect_stderr(stderr: &str) -> Vec<TimeSpan> {
    parse_silencedetect_stderr_with_duration(stderr, None)
}

pub fn parse_silencedetect_stderr_with_duration(
    stderr: &str,
    total_duration_sec: Option<f64>,
) -> Vec<TimeSpan> {
    let mut spans = Vec::new();
    let mut current_start: Option<f64> = None;

    for line in stderr.lines() {
        if let Some(pos) = line.find("silence_start:") {
            let val = line[pos + "silence_start:".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(t) = token.parse::<f64>()
                && t.is_finite()
            {
                current_start = Some(t.max(0.0));
            }
        } else if let Some(pos) = line.find("silence_end:") {
            let val = line[pos + "silence_end:".len()..].trim();
            if let Some(token) = val.split_whitespace().next()
                && let Ok(end) = token.parse::<f64>()
                && end.is_finite()
                && let Some(start) = current_start.take()
            {
                let clamped_end = end.max(0.0);
                if clamped_end > start {
                    spans.push(TimeSpan {
                        start_sec: start,
                        end_sec: clamped_end,
                    });
                }
            }
        }
    }

    if let (Some(start), Some(total)) = (current_start, total_duration_sec)
        && total.is_finite()
        && total > start
    {
        spans.push(TimeSpan {
            start_sec: start,
            end_sec: total,
        });
    }

    spans
}

pub fn measure_loudness(
    toolchain: &MediaToolchain,
    path: &Path,
) -> Result<Option<f64>, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let out = Command::new(ffmpeg)
        .args(["-hide_banner", "-vn", "-i"])
        .arg(path)
        .args(["-af", "ebur128=framelog=verbose", "-f", "null", "-"])
        .output()?;

    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(MediaError::ProcessFailed(stderr.to_string()));
    }
    Ok(parse_ebur128_integrated_lufs(&stderr))
}

pub fn parse_ebur128_integrated_lufs(stderr: &str) -> Option<f64> {
    let mut last_i: Option<f64> = None;
    for line in stderr.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("I:")
            && let Some(token) = rest.split_whitespace().next()
            && let Ok(val) = token.parse::<f64>()
            && val.is_finite()
        {
            last_i = Some(val);
        }
    }
    last_i
}

pub fn extract_waveform_peaks(
    toolchain: &MediaToolchain,
    path: &Path,
    bucket_count: usize,
) -> Result<Vec<f32>, MediaError> {
    let (peaks, _beats) = extract_waveform_and_beats(toolchain, path, bucket_count)?;
    Ok(peaks)
}

#[derive(Debug, Clone, Default)]
pub struct AudioAnalysisResult {
    pub waveform_peaks: Vec<f32>,
    pub beats: Vec<f64>,
    pub bpm: Option<f64>,
    pub bpm_confidence: Option<f64>,
    pub downbeats_sec: Vec<f64>,
    pub energy_sections: Vec<AudioEnergySection>,
    pub sfx_peak_onset_sec: Option<f64>,
    pub sfx_tail_decay_sec: Option<f64>,
}

pub fn extract_waveform_and_beats(
    toolchain: &MediaToolchain,
    path: &Path,
    bucket_count: usize,
) -> Result<(Vec<f32>, Vec<f64>), MediaError> {
    let intel = extract_audio_intelligence(toolchain, path, bucket_count)?;
    Ok((intel.waveform_peaks, intel.beats))
}

pub fn extract_audio_intelligence(
    toolchain: &MediaToolchain,
    path: &Path,
    bucket_count: usize,
) -> Result<AudioAnalysisResult, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    let mut child = Command::new(ffmpeg)
        .args(["-hide_banner", "-v", "error", "-vn", "-i"])
        .arg(path)
        .args([
            "-t", "1800", "-ac", "1", "-ar", "4000", "-f", "f32le", "pipe:1",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    // Drain stderr concurrently on a background thread so FFmpeg can never deadlock on a full pipe.
    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });

    let mut samples: Vec<f32> = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let mut buf = [0u8; 65_536];
        let mut carry = [0u8; 4];
        let mut carry_len = 0usize;

        loop {
            let n = stdout.read(&mut buf)?;
            if n == 0 {
                break;
            }
            let mut slice = &buf[..n];
            if carry_len > 0 {
                let need = 4 - carry_len;
                if slice.len() >= need {
                    carry[carry_len..4].copy_from_slice(&slice[..need]);
                    if samples.len() < MAX_WAVEFORM_SAMPLES {
                        samples.push(f32::from_le_bytes(carry));
                    }
                    slice = &slice[need..];
                    carry_len = 0;
                } else {
                    carry[carry_len..carry_len + slice.len()].copy_from_slice(slice);
                    carry_len += slice.len();
                    continue;
                }
            }
            let (chunks, rem) = slice.as_chunks::<4>();
            for b in chunks {
                if samples.len() >= MAX_WAVEFORM_SAMPLES {
                    break;
                }
                samples.push(f32::from_le_bytes(*b));
            }
            if !rem.is_empty() {
                carry[..rem.len()].copy_from_slice(rem);
                carry_len = rem.len();
            }
        }
    }

    let status = child.wait()?;
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(MediaError::ProcessFailed(stderr_text));
    }

    Ok(analyze_audio_samples(
        &samples,
        WAVEFORM_SAMPLE_RATE,
        bucket_count,
    ))
}

pub fn compute_peaks_from_f32_samples(samples: &[f32], bucket_count: usize) -> Vec<f32> {
    if samples.is_empty() || bucket_count == 0 {
        return Vec::new();
    }
    let n = samples.len();
    let buckets = bucket_count.min(n);
    let mut peaks = Vec::with_capacity(buckets);
    for i in 0..buckets {
        let start = (i * n) / buckets;
        let end = (((i + 1) * n) / buckets).max(start + 1).min(n);
        let peak = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|s| s.abs().clamp(0.0, 1.0))
            .fold(0.0_f32, f32::max);
        peaks.push(peak);
    }
    peaks
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// In-place radix-2 Cooley-Tukey FFT. `real.len()` must be a power of two.
fn fft_radix2(real: &mut [f64], imag: &mut [f64]) {
    let n = real.len();
    debug_assert!(n.is_power_of_two() && imag.len() == n);

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            real.swap(i, j);
            imag.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle_step = -2.0 * std::f64::consts::PI / len as f64;
        let (w_sin, w_cos) = angle_step.sin_cos();
        for start in (0..n).step_by(len) {
            let mut wr = 1.0_f64;
            let mut wi = 0.0_f64;
            for k in 0..half {
                let u_idx = start + k;
                let v_idx = u_idx + half;
                let tr = wr * real[v_idx] - wi * imag[v_idx];
                let ti = wr * imag[v_idx] + wi * real[v_idx];
                real[v_idx] = real[u_idx] - tr;
                imag[v_idx] = imag[u_idx] - ti;
                real[u_idx] += tr;
                imag[u_idx] += ti;
                let next_wr = wr * w_cos - wi * w_sin;
                wi = wr * w_sin + wi * w_cos;
                wr = next_wr;
            }
        }
        len <<= 1;
    }
}

struct SpectralOnsetCurve {
    flux: Vec<f64>,
    bass: Vec<f64>,
    hop: usize,
}

/// Computes a 4-band log-magnitude spectral-flux onset envelope and bass energy curve.
fn compute_spectral_flux(samples: &[f32], sample_rate: f64) -> Option<SpectralOnsetCurve> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return None;
    }
    let win = ((sample_rate * 0.064).round() as usize)
        .next_power_of_two()
        .clamp(64, 2048);
    let hop = (win / 4).max(16);
    if samples.len() < win {
        return None;
    }

    let hann: Vec<f64> = (0..win)
        .map(|i| {
            let phase = 2.0 * std::f64::consts::PI * i as f64 / (win - 1).max(1) as f64;
            0.5 * (1.0 - phase.cos())
        })
        .collect();

    let num_frames = (samples.len() - win) / hop + 1;
    let half_bins = win / 2;
    let bin_hz = sample_rate / win as f64;
    let band_weights = [1.2_f64, 1.0, 1.0, 1.1];

    let mut re = vec![0.0_f64; win];
    let mut im = vec![0.0_f64; win];
    let mut prev_log = [0.0_f64; 4];
    let mut raw_flux = Vec::with_capacity(num_frames);
    let mut bass = Vec::with_capacity(num_frames);

    for frame_idx in 0..num_frames {
        let start = frame_idx * hop;
        for i in 0..win {
            let s = samples[start + i];
            let clean = if s.is_finite() { f64::from(s) } else { 0.0 };
            re[i] = clean * hann[i];
            im[i] = 0.0;
        }
        fft_radix2(&mut re, &mut im);

        let mut bands = [0.0_f64; 4];
        for k in 1..=half_bins {
            let mag = re[k].hypot(im[k]);
            let freq = k as f64 * bin_hz;
            let b = if freq < 150.0 {
                0
            } else if freq < 500.0 {
                1
            } else if freq < 1200.0 {
                2
            } else {
                3
            };
            bands[b] += mag;
        }

        let mut log_bands = [0.0_f64; 4];
        let mut frame_flux = 0.0_f64;
        for b in 0..4 {
            log_bands[b] = (1.0 + 10.0 * (bands[b] / win as f64)).ln();
            if frame_idx > 0 {
                frame_flux += band_weights[b] * (log_bands[b] - prev_log[b]).max(0.0);
            } else {
                frame_flux += band_weights[b] * log_bands[b];
            }
        }
        prev_log = log_bands;
        raw_flux.push(frame_flux);
        bass.push(log_bands[0]);
    }

    // Local moving-mean subtraction to suppress steady-state background energy
    let radius = 10usize;
    let mut flux = vec![0.0_f64; raw_flux.len()];
    for i in 0..raw_flux.len() {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius + 1).min(raw_flux.len());
        let mean = raw_flux[lo..hi].iter().sum::<f64>() / (hi - lo).max(1) as f64;
        flux[i] = (raw_flux[i] - 0.85 * mean).max(0.0);
    }

    Some(SpectralOnsetCurve { flux, bass, hop })
}

/// Estimates tempo (BPM) and confidence in `[0.0, 1.0]` via normalized autocorrelation.
fn estimate_bpm_autocorrelation(
    flux: &[f64],
    sample_rate: f64,
    hop: usize,
) -> (Option<f64>, Option<f64>) {
    let fps = sample_rate / hop as f64;
    let duration_sec = (flux.len() * hop) as f64 / sample_rate;
    if duration_sec < 1.5 || flux.len() < 16 {
        return (None, None);
    }

    let max_flux = flux.iter().copied().fold(0.0_f64, f64::max);
    if max_flux < 1e-4 {
        return (None, None);
    }

    let min_lag = ((60.0 * fps / 185.0).floor() as usize).max(2);
    let max_lag = ((60.0 * fps / 55.0).ceil() as usize).min(flux.len() / 2);
    if min_lag >= max_lag {
        return (None, None);
    }

    let mean = flux.iter().sum::<f64>() / flux.len() as f64;
    let zm: Vec<f64> = flux.iter().map(|&v| v - mean).collect();

    let mut acf = vec![0.0_f64; max_lag + 1];
    for lag in min_lag..=max_lag {
        let n = zm.len() - lag;
        let mut num = 0.0_f64;
        let mut den_a = 0.0_f64;
        let mut den_b = 0.0_f64;
        for i in 0..n {
            let a = zm[i];
            let b = zm[i + lag];
            num += a * b;
            den_a += a * a;
            den_b += b * b;
        }
        let denom = (den_a * den_b).sqrt();
        acf[lag] = if denom > 1e-12 {
            (num / denom).clamp(-1.0, 1.0)
        } else {
            0.0
        };
    }

    let mut best_lag = min_lag;
    let mut best_score = f64::NEG_INFINITY;
    for lag in min_lag..=max_lag {
        let bpm = 60.0 * fps / lag as f64;
        let prior = (-0.5 * ((bpm.log2() - 120.0_f64.log2()) / 0.75).powi(2)).exp();
        let double_lag = if lag * 2 <= max_lag {
            acf[lag * 2].max(0.0)
        } else {
            0.0
        };
        let half_lag = if lag / 2 >= min_lag {
            acf[lag / 2].max(0.0)
        } else {
            0.0
        };
        let harmonic = 0.70 * acf[lag] + 0.20 * double_lag + 0.10 * half_lag;
        let score = harmonic * (0.85 + 0.15 * prior);
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    let raw_conf = acf[best_lag].clamp(0.0, 1.0);
    if raw_conf < 0.12 {
        return (None, None);
    }

    // Parabolic interpolation around best_lag for sub-frame precision
    let refined_lag = if best_lag > min_lag && best_lag < max_lag {
        let y0 = acf[best_lag - 1];
        let y1 = acf[best_lag];
        let y2 = acf[best_lag + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-9 {
            let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5);
            best_lag as f64 + delta
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let bpm = ((60.0 * fps / refined_lag) * 10.0).round() / 10.0;
    (Some(bpm), Some(round3(raw_conf)))
}

/// DP beat tracking + 4/4 downbeat phase selection.
fn track_beats_and_downbeats_dp(
    flux: &[f64],
    bass: &[f64],
    sample_rate: f64,
    hop: usize,
    bpm: Option<f64>,
) -> (Vec<f64>, Vec<f64>) {
    let max_flux = flux.iter().copied().fold(0.0_f64, f64::max);
    if max_flux < 1e-4 || flux.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let norm_flux: Vec<f64> = flux.iter().map(|&v| v / max_flux).collect();

    let beat_frames: Vec<usize> = if let Some(bpm_val) = bpm {
        let fps = sample_rate / hop as f64;
        let period = (60.0 * fps / bpm_val).max(2.0);
        let tau_min = (0.5 * period).round().max(1.0) as usize;
        let tau_max = (1.5 * period).round().max(tau_min as f64 + 1.0) as usize;
        let alpha = 2.0_f64;

        let mut dp = vec![0.0_f64; norm_flux.len()];
        let mut backptr = vec![None::<usize>; norm_flux.len()];

        for t in 0..norm_flux.len() {
            let mut best_prev_score = 0.0_f64;
            let mut best_prev = None;
            if t >= tau_min {
                let max_tau = tau_max.min(t);
                for tau in tau_min..=max_tau {
                    let prev_t = t - tau;
                    let penalty = alpha * (tau as f64 / period).ln().powi(2);
                    let cand = dp[prev_t] - penalty;
                    if cand > best_prev_score {
                        best_prev_score = cand;
                        best_prev = Some(prev_t);
                    }
                }
            }
            dp[t] = norm_flux[t] + best_prev_score;
            backptr[t] = best_prev;
        }

        let tail_len = (period.ceil() as usize).min(dp.len()).max(1);
        let tail_start = dp.len() - tail_len;
        let mut cur = (tail_start..dp.len())
            .max_by(|&a, &b| dp[a].total_cmp(&dp[b]))
            .unwrap_or(dp.len() - 1);

        let mut frames = Vec::new();
        loop {
            if norm_flux[cur] > 0.05 || frames.is_empty() {
                frames.push(cur);
            }
            match backptr[cur] {
                Some(prev) => cur = prev,
                None => break,
            }
        }
        frames.reverse();
        frames
    } else {
        // Fallback adaptive peak-picking for short or non-periodic clips
        let local_radius = ((sample_rate / hop as f64) * 0.3).round().max(3.0) as usize;
        let min_gap_frames = ((sample_rate / hop as f64) * 0.22).round().max(1.0) as usize;
        let mut frames = Vec::new();
        let mut last_f: Option<usize> = None;
        for i in 0..norm_flux.len() {
            let lo = i.saturating_sub(local_radius);
            let hi = (i + local_radius + 1).min(norm_flux.len());
            let local_mean = norm_flux[lo..hi].iter().sum::<f64>() / (hi - lo).max(1) as f64;
            let is_local_max = (i == 0 || norm_flux[i] >= norm_flux[i - 1])
                && (i + 1 == norm_flux.len() || norm_flux[i] > norm_flux[i + 1]);
            if is_local_max
                && norm_flux[i] > 0.15
                && norm_flux[i] > local_mean * 1.6
                && last_f.is_none_or(|prev| i - prev >= min_gap_frames)
            {
                frames.push(i);
                last_f = Some(i);
            }
        }
        frames
    };

    let beats: Vec<f64> = beat_frames
        .iter()
        .map(|&f| round3((f * hop) as f64 / sample_rate))
        .collect();

    let downbeats = if beat_frames.len() >= 4 {
        let max_bass = bass.iter().copied().fold(1e-6_f64, f64::max);
        let best_phase = (0..4)
            .max_by(|&pa, &pb| {
                let score_phase = |phase: usize| -> f64 {
                    beat_frames
                        .iter()
                        .skip(phase)
                        .step_by(4)
                        .map(|&f| norm_flux[f] + 0.5 * (bass[f] / max_bass))
                        .sum()
                };
                score_phase(pa).total_cmp(&score_phase(pb))
            })
            .unwrap_or(0);
        beats.iter().skip(best_phase).step_by(4).copied().collect()
    } else if let Some(&first) = beats.first() {
        vec![first]
    } else {
        Vec::new()
    };

    (beats, downbeats)
}

/// Segments audio into coarse energy sections (`"low"`, `"medium"`, `"high"`).
pub fn detect_energy_sections(samples: &[f32], sample_rate: f64) -> Vec<AudioEnergySection> {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return Vec::new();
    }
    let duration_sec = samples.len() as f64 / sample_rate;
    if duration_sec < 0.2 {
        return Vec::new();
    }

    let win = ((sample_rate * 0.5).round() as usize).max(1);
    let mut windows: Vec<(f64, f64, f64)> = Vec::new();
    let mut start = 0usize;
    while start < samples.len() {
        let end = (start + win).min(samples.len());
        if end - start < win / 3 && !windows.is_empty() {
            // Fold short trailing tail into previous window end
            if let Some(last) = windows.last_mut() {
                last.1 = end as f64 / sample_rate;
            }
            break;
        }
        let sum_sq: f64 = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        let rms = (sum_sq / (end - start).max(1) as f64).sqrt();
        windows.push((start as f64 / sample_rate, end as f64 / sample_rate, rms));
        start = end;
    }

    if windows.is_empty() {
        return Vec::new();
    }

    let mut sorted_rms: Vec<f64> = windows.iter().map(|w| w.2).collect();
    sorted_rms.sort_by(f64::total_cmp);
    let p95_idx = ((sorted_rms.len() as f64 * 0.95).floor() as usize).min(sorted_rms.len() - 1);
    let ref_rms = sorted_rms[p95_idx].max(1e-6);

    let classify = |e: f64| -> &'static str {
        if e < 0.28 {
            "low"
        } else if e < 0.62 {
            "medium"
        } else {
            "high"
        }
    };

    let mut labeled: Vec<(f64, f64, f64, &'static str)> = windows
        .into_iter()
        .map(|(s, e, rms)| {
            let norm = (rms / ref_rms).clamp(0.0, 1.0);
            (s, e, norm, classify(norm))
        })
        .collect();

    // Smooth single-window blips when there are at least 4 windows
    if labeled.len() >= 4 {
        for i in 1..(labeled.len() - 1) {
            if labeled[i - 1].3 == labeled[i + 1].3 && labeled[i].3 != labeled[i - 1].3 {
                labeled[i].3 = labeled[i - 1].3;
            }
        }
    }

    let mut sections: Vec<AudioEnergySection> = Vec::new();
    for (s, e, energy, label) in labeled {
        if let Some(last) = sections.last_mut()
            && last.label == label
        {
            let prev_dur = last.end_sec - last.start_sec;
            let cur_dur = e - s;
            let total_dur = (prev_dur + cur_dur).max(1e-6);
            last.energy_level =
                round3((last.energy_level * prev_dur + energy * cur_dur) / total_dur);
            last.end_sec = round3(e);
        } else {
            sections.push(AudioEnergySection {
                start_sec: round3(s),
                end_sec: round3(e),
                energy_level: round3(energy),
                label: label.to_string(),
            });
        }
    }

    sections
}

/// Detects transient SFX peak onset and tail decay duration in seconds.
pub fn detect_sfx_anchors(samples: &[f32], sample_rate: f64) -> (Option<f64>, Option<f64>) {
    if samples.is_empty() || !sample_rate.is_finite() || sample_rate <= 0.0 {
        return (None, None);
    }
    let win = ((sample_rate * 0.010).round() as usize).max(4);
    let hop = (win / 2).max(2);
    if samples.len() < win {
        return (None, None);
    }

    let num_frames = (samples.len() - win) / hop + 1;
    let mut env = Vec::with_capacity(num_frames);
    for idx in 0..num_frames {
        let start = idx * hop;
        let end = (start + win).min(samples.len());
        let sum_sq: f64 = samples[start..end]
            .iter()
            .filter(|s| s.is_finite())
            .map(|&s| f64::from(s) * f64::from(s))
            .sum();
        env.push((sum_sq / (end - start).max(1) as f64).sqrt());
    }

    let (peak_idx, &peak_val) = env
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .unwrap_or((0, &0.0));
    if peak_val < 1e-4 {
        return (None, None);
    }

    let onset_thresh = peak_val * 0.15;
    let mut onset_idx = peak_idx;
    while onset_idx > 0 && env[onset_idx - 1] >= onset_thresh {
        onset_idx -= 1;
    }

    let decay_thresh = peak_val * 0.10;
    let quiet_run_needed = 10usize; // ~50ms below -20 dB of peak
    let mut quiet_run = 0usize;
    let mut decay_idx = env.len() - 1;
    for (idx, &val) in env.iter().enumerate().skip(peak_idx + 1) {
        if val < decay_thresh {
            quiet_run += 1;
            if quiet_run >= quiet_run_needed {
                decay_idx = idx + 1 - quiet_run_needed;
                break;
            }
        } else {
            quiet_run = 0;
        }
    }

    let onset_sec = round3((onset_idx * hop) as f64 / sample_rate);
    let peak_sec = (peak_idx * hop) as f64 / sample_rate;
    let decay_end_sec = (decay_idx * hop) as f64 / sample_rate;
    let tail_decay_sec = round3((decay_end_sec - peak_sec).max(0.0));

    (Some(onset_sec), Some(tail_decay_sec))
}

/// Runs full pure-Rust audio intelligence (waveform, spectral-flux beats, BPM, downbeats, sections, SFX).
pub fn analyze_audio_samples(
    samples: &[f32],
    sample_rate: f64,
    bucket_count: usize,
) -> AudioAnalysisResult {
    let waveform_peaks = compute_peaks_from_f32_samples(samples, bucket_count);
    let Some(curve) = compute_spectral_flux(samples, sample_rate) else {
        return AudioAnalysisResult {
            waveform_peaks,
            ..Default::default()
        };
    };

    let (bpm, bpm_confidence) = estimate_bpm_autocorrelation(&curve.flux, sample_rate, curve.hop);
    let (beats, downbeats_sec) =
        track_beats_and_downbeats_dp(&curve.flux, &curve.bass, sample_rate, curve.hop, bpm);
    let energy_sections = detect_energy_sections(samples, sample_rate);
    let (sfx_peak_onset_sec, sfx_tail_decay_sec) = detect_sfx_anchors(samples, sample_rate);

    AudioAnalysisResult {
        waveform_peaks,
        beats,
        bpm,
        bpm_confidence,
        downbeats_sec,
        energy_sections,
        sfx_peak_onset_sec,
        sfx_tail_decay_sec,
    }
}

/// Spectral-flux + DP beat detector running directly on decoded mono PCM samples.
pub fn detect_beats_from_f32_samples(samples: &[f32], sample_rate: f64) -> Vec<f64> {
    analyze_audio_samples(samples, sample_rate, 0).beats
}

pub fn generate_proxy(
    toolchain: &MediaToolchain,
    input: &Path,
    output: &Path,
    max_height: u32,
) -> Result<(), MediaError> {
    let caps = toolchain.detect_capabilities();
    generate_proxy_with_encoders(toolchain, input, output, max_height, &caps.hw_encoders)
}

pub fn generate_proxy_with_encoders(
    toolchain: &MediaToolchain,
    input: &Path,
    output: &Path,
    max_height: u32,
    hw_encoders: &[String],
) -> Result<(), MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let even_max_h = (max_height.max(2)) & !1;
    let scale_filter = format!("scale=-2:'trunc(min({even_max_h},ih)/2)*2'");
    let encoder = if hw_encoders.iter().any(|e| e == "h264_videotoolbox") {
        "h264_videotoolbox"
    } else if hw_encoders.iter().any(|e| e == "h264_nvenc") {
        "h264_nvenc"
    } else {
        "libx264"
    };

    let run_with_encoder = |enc: &str| -> Result<(), MediaError> {
        let mut cmd = Command::new(ffmpeg);
        cmd.args(["-y", "-hide_banner", "-v", "error", "-i"])
            .arg(input)
            .args(["-vf", &scale_filter, "-pix_fmt", "yuv420p", "-c:v", enc]);
        match enc {
            "libx264" => {
                cmd.args(["-preset", "veryfast", "-crf", "26"]);
            }
            "h264_nvenc" => {
                cmd.args(["-preset", "p4", "-b:v", "2500k"]);
            }
            _ => {
                cmd.args(["-b:v", "2500k"]);
            }
        }
        cmd.args(["-c:a", "aac", "-b:a", "128k", "-movflags", "+faststart"])
            .arg(output);

        let out = cmd.output()?;
        if !out.status.success() {
            return Err(MediaError::ProcessFailed(
                String::from_utf8_lossy(&out.stderr).to_string(),
            ));
        }
        Ok(())
    };

    match run_with_encoder(encoder) {
        Ok(()) => Ok(()),
        Err(hw_err) if encoder != "libx264" => {
            tracing::warn!(
                encoder,
                "hardware proxy encode failed ({hw_err}); falling back to libx264"
            );
            run_with_encoder("libx264")
        }
        Err(e) => Err(e),
    }
}

/// Generate a compact 480p low-FPS proxy MP4 suitable for native multimodal LLM video/audio inspection.
pub fn generate_llm_video_proxy(
    toolchain: &MediaToolchain,
    input: &Path,
    output: &Path,
    max_duration_sec: f64,
) -> Result<PathBuf, MediaError> {
    let ffmpeg = toolchain
        .ffmpeg_path
        .as_ref()
        .ok_or_else(|| MediaError::ToolchainUnavailable("ffmpeg not found".to_string()))?;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let capped_dur = if max_duration_sec.is_finite() && max_duration_sec > 0.5 {
        max_duration_sec.min(60.0)
    } else {
        30.0
    };

    let mut child = Command::new(ffmpeg)
        .args(["-y", "-hide_banner", "-v", "error", "-i"])
        .arg(input)
        .args([
            "-t",
            &format!("{capped_dur:.2}"),
            "-vf",
            "scale=-2:'trunc(min(480,ih)/2)*2',fps=4",
            "-pix_fmt",
            "yuv420p",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-crf",
            "32",
            "-maxrate",
            "350k",
            "-bufsize",
            "700k",
            "-c:a",
            "aac",
            "-ac",
            "1",
            "-ar",
            "16000",
            "-b:a",
            "32k",
            "-movflags",
            "+faststart",
        ])
        .arg(output)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;

    let stderr_handle = child.stderr.take().map(|mut err_pipe| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err_pipe.read_to_string(&mut buf);
            buf
        })
    });

    let status = child.wait()?;
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    if !status.success() {
        return Err(MediaError::ProcessFailed(stderr));
    }

    let valid = output.metadata().is_ok_and(|m| m.is_file() && m.len() > 0);
    if !valid {
        return Err(MediaError::ProcessFailed(format!(
            "ffmpeg produced empty LLM video proxy at '{}'",
            output.display()
        )));
    }
    Ok(output.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_silencedetect_output_including_trailing_eof_and_clamps_negative() {
        let log = r#"
[silencedetect @ 0x123] silence_start: -0.020
[silencedetect @ 0x123] silence_end: 0.450 | silence_duration: 0.470
[silencedetect @ 0x123] silence_start: 1.245
[silencedetect @ 0x123] silence_end: 1.890 | silence_duration: 0.645
[silencedetect @ 0x123] silence_start: 5.100
"#;
        let spans = parse_silencedetect_stderr_with_duration(log, Some(6.0));
        assert_eq!(spans.len(), 3);
        assert!((spans[0].start_sec - 0.0).abs() < 1e-6);
        assert!((spans[0].end_sec - 0.450).abs() < 1e-3);
        assert!((spans[1].start_sec - 1.245).abs() < 1e-3);
        assert!((spans[2].start_sec - 5.100).abs() < 1e-3);
        assert!((spans[2].end_sec - 6.000).abs() < 1e-3);
    }

    #[test]
    fn parses_ebur128_integrated_lufs_and_ignores_non_finite() {
        let log = r#"
  Summary:
    Integrated loudness:
      I:         -14.2 LUFS
      Threshold: -24.5 LUFS
"#;
        let lufs = parse_ebur128_integrated_lufs(log).unwrap();
        assert!((lufs - (-14.2)).abs() < 1e-3);

        let silent_log = "  I:         -inf LUFS\n";
        assert_eq!(parse_ebur128_integrated_lufs(silent_log), None);
    }

    #[test]
    fn detects_beats_from_periodic_pulses_and_parses_scdet() {
        // Synthesize 3 seconds of 4kHz PCM with percussive impulses every 0.5s (120 BPM)
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 3];
        for beat_idx in 0..6 {
            let start = beat_idx * (sr / 2) + 200;
            for offset in 0..80 {
                if start + offset < pcm.len() {
                    pcm[start + offset] = 0.85 * (1.0 - offset as f32 / 80.0);
                }
            }
        }
        let beats = detect_beats_from_f32_samples(&pcm, sr as f64);
        assert!(beats.len() >= 4, "expected at least 4 beats, got {beats:?}");

        let scdet_log =
            "frame:12 pts:36000 pts_time:1.2\nlavfi.scd.time=1.200000\nlavfi.scd.time=4.750000\n";
        let cuts = parse_scdet_stderr(scdet_log);
        assert_eq!(cuts, vec![1.2, 4.75]);

        let reframe = estimate_default_reframe(Some(1920), Some(1080)).unwrap();
        assert!(reframe.width > 0.31 && reframe.width < 0.32);
        assert!(reframe.x > 0.34 && reframe.x < 0.35);
    }

    #[test]
    fn computes_waveform_peaks_proportionally_without_tail_truncation() {
        let samples = vec![0.1, -0.8, 0.2, 0.4, -0.95, 0.3];
        let peaks = compute_peaks_from_f32_samples(&samples, 3);
        assert_eq!(peaks.len(), 3);
        assert!((peaks[0] - 0.8).abs() < 1e-6);
        assert!((peaks[1] - 0.4).abs() < 1e-6);
        assert!((peaks[2] - 0.95).abs() < 1e-6);

        let mut long_samples = vec![0.1_f32; 190];
        long_samples[189] = 0.99;
        let long_peaks = compute_peaks_from_f32_samples(&long_samples, 96);
        assert_eq!(long_peaks.len(), 96);
        assert!((long_peaks[95] - 0.99).abs() < 1e-6);
    }

    #[test]
    fn analyzes_periodic_bpm_confidence_and_downbeats() {
        // 8 seconds at 4 kHz with 120 BPM impulses (every 0.5s) and accented downbeats every 2.0s
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 8];
        for beat_idx in 0..16 {
            let start = beat_idx * (sr / 2) + 200;
            let amp = if beat_idx % 4 == 0 {
                0.95_f32
            } else {
                0.55_f32
            };
            for offset in 0..120 {
                if start + offset < pcm.len() {
                    let t = offset as f32 / sr as f32;
                    let tone = (2.0 * std::f32::consts::PI * 90.0 * t).sin();
                    pcm[start + offset] = amp * (1.0 - offset as f32 / 120.0) * tone;
                }
            }
        }
        let res = analyze_audio_samples(&pcm, sr as f64, 64);
        let bpm = res.bpm.expect("expected BPM estimate");
        assert!(
            (bpm - 120.0).abs() < 4.0,
            "expected BPM near 120, got {bpm}"
        );
        let conf = res.bpm_confidence.expect("expected BPM confidence");
        assert!(conf > 0.35, "expected high BPM confidence, got {conf}");
        assert!(
            res.beats.len() >= 12,
            "expected >= 12 DP beats, got {:?}",
            res.beats
        );
        assert!(
            res.downbeats_sec.len() >= 3,
            "expected >= 3 downbeats, got {:?}",
            res.downbeats_sec
        );
    }

    #[test]
    fn detects_energy_sections_across_dynamic_levels() {
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 6];
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = i as f32 / sr as f32;
            let carrier = (2.0 * std::f32::consts::PI * 220.0 * t).sin();
            let amp = if t < 2.0 {
                0.08
            } else if t < 4.0 {
                0.42
            } else {
                0.90
            };
            *sample = amp * carrier;
        }
        let sections = detect_energy_sections(&pcm, sr as f64);
        assert!(
            sections.len() >= 3,
            "expected at least 3 sections, got {sections:?}"
        );
        assert_eq!(sections.first().unwrap().label, "low");
        assert_eq!(sections.last().unwrap().label, "high");
        assert!(sections.last().unwrap().energy_level > sections.first().unwrap().energy_level);
    }

    #[test]
    fn detects_sfx_transient_onset_and_tail_decay() {
        let sr = 4000usize;
        let mut pcm = vec![0.0_f32; sr * 2];
        let onset_sample = sr / 2; // 0.50s
        let decay_samples = (sr as f32 * 0.45) as usize; // 0.45s tail
        for offset in 0..decay_samples {
            let idx = onset_sample + offset;
            if idx < pcm.len() {
                let env = (-6.0 * (offset as f32 / decay_samples as f32)).exp();
                let sig = (2.0 * std::f32::consts::PI * 440.0 * (offset as f32 / sr as f32)).sin();
                pcm[idx] = 0.95 * env * sig;
            }
        }
        let (onset, tail) = detect_sfx_anchors(&pcm, sr as f64);
        let onset = onset.expect("expected SFX onset");
        let tail = tail.expect("expected SFX tail decay");
        assert!(
            (onset - 0.5).abs() < 0.05,
            "expected onset near 0.5s, got {onset}"
        );
        assert!(
            tail > 0.10 && tail < 0.60,
            "expected tail decay in (0.10, 0.60)s, got {tail}"
        );
    }
}
