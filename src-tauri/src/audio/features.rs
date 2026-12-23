use crate::audio::decoder::AudioDecoder;
use crate::library::db::{now_unix_secs, LibraryDb, TrackAcousticFeatures, TrackRecord};
use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisProgress {
    pub phase: String,
    pub analyzed: usize,
    pub total: usize,
    pub current_title: String,
}

/// 纯 Rust 离线声学特征提取（BPM、能量、明亮度、温暖度、动态范围）
pub fn extract_acoustic_features(track: &TrackRecord) -> Result<TrackAcousticFeatures, String> {
    let mut dec = AudioDecoder::open(track, Some(88_200))?;
    let info = dec.info().clone();
    let sr = info.decoded_sample_rate.max(8_000);
    let ch = info.channels.max(1) as usize;

    // 跳过前奏，从歌曲 20% 处（上限 25 秒）开始采样最多 16 秒
    let seek_ms = if track.duration_ms > 20_000 {
        (track.duration_ms / 5).min(25_000)
    } else {
        0
    };
    if seek_ms > 0 {
        let _ = dec.seek_relative_ms(seek_ms);
    }

    let max_samples = (sr as usize).saturating_mul(16);
    let mut mono = Vec::with_capacity(max_samples.min(sr as usize * 16));
    while mono.len() < max_samples {
        let Some(buf) = dec.next_buffer()? else {
            break;
        };
        let f32_interleaved = buf.to_f32_interleaved();
        for frame in f32_interleaved.chunks_exact(ch) {
            let sum: f32 = frame.iter().copied().sum();
            mono.push(sum / ch as f32);
            if mono.len() >= max_samples {
                break;
            }
        }
    }

    if mono.len() < 2048 {
        return Ok(TrackAcousticFeatures {
            track_id: track.id,
            bpm: 100.0,
            energy: 0.45,
            brightness: 0.45,
            warmth: 0.45,
            dynamic_range: 0.55,
            analyzed_at: now_unix_secs(),
        });
    }

    Ok(analyze_mono_pcm(track.id, &mono, sr))
}

pub fn analyze_mono_pcm(track_id: i64, mono: &[f32], sr: u32) -> TrackAcousticFeatures {
    // 1. 计算 RMS 能量与峰值动态范围
    let mut sq_sum = 0.0f64;
    let mut peak = 0.0f32;
    for &s in mono {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        sq_sum += (s as f64) * (s as f64);
    }
    let rms = (sq_sum / mono.len() as f64).sqrt().max(1e-6) as f32;
    let rms_db = 20.0 * rms.log10();
    // 典型无损音乐 RMS 在 -28dB ~ -6dB 之间
    let energy = ((rms_db + 30.0) / 24.0).clamp(0.05, 1.0);

    let crest_db = 20.0 * (peak.max(rms) / rms).log10();
    let dynamic_range = ((crest_db - 4.0) / 16.0).clamp(0.05, 1.0);

    // 2. 频谱质心（明亮度）与低频能量比（温暖度）
    let fft_len = 2048usize;
    let hann: Vec<f32> = (0..fft_len)
        .map(|i| 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / fft_len as f32).cos()))
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(fft_len);
    let mut buf = vec![Complex::new(0.0f32, 0.0f32); fft_len];

    let hop = (mono.len() / 24).max(fft_len);
    let bin_hz = sr as f32 / fft_len as f32;
    let mut centroid_sum = 0.0f64;
    let mut warmth_sum = 0.0f64;
    let mut frames_counted = 0usize;

    let mut pos = 0usize;
    while pos + fft_len <= mono.len() && frames_counted < 28 {
        for i in 0..fft_len {
            buf[i] = Complex::new(mono[pos + i] * hann[i], 0.0);
        }
        fft.process(&mut buf);

        let mut mag_sum = 0.0f64;
        let mut weighted_freq = 0.0f64;
        let mut low_energy = 0.0f64;
        let max_bin = (fft_len / 2).min((18_000.0 / bin_hz) as usize);

        for k in 1..max_bin {
            let freq = k as f32 * bin_hz;
            let m = buf[k].norm() as f64;
            mag_sum += m;
            weighted_freq += m * freq as f64;
            if (25.0..=260.0).contains(&freq) {
                low_energy += m;
            }
        }
        if mag_sum > 1e-6 {
            centroid_sum += weighted_freq / mag_sum;
            warmth_sum += low_energy / mag_sum;
            frames_counted += 1;
        }
        pos += hop;
    }

    let avg_centroid = if frames_counted > 0 {
        (centroid_sum / frames_counted as f64) as f32
    } else {
        1800.0
    };
    let brightness = ((avg_centroid - 450.0) / 4200.0).clamp(0.05, 1.0);
    let avg_warmth = if frames_counted > 0 {
        (warmth_sum / frames_counted as f64) as f32
    } else {
        0.3
    };
    let warmth = (avg_warmth * 2.2).clamp(0.05, 1.0);

    // 3. 10ms Onset 包络自相关估测 BPM
    let bpm = estimate_bpm(mono, sr);

    TrackAcousticFeatures {
        track_id,
        bpm,
        energy,
        brightness,
        warmth,
        dynamic_range,
        analyzed_at: now_unix_secs(),
    }
}

fn estimate_bpm(mono: &[f32], sr: u32) -> f32 {
    let win_samples = (sr as usize / 100).max(64); // ~10ms 帧
    let env_rate = sr as f32 / win_samples as f32; // ~100 Hz

    let mut energies = Vec::with_capacity(mono.len() / win_samples + 1);
    for chunk in mono.chunks(win_samples) {
        let mut s = 0.0f32;
        for &x in chunk {
            s += x * x;
        }
        energies.push((s / chunk.len() as f32).sqrt());
    }

    if energies.len() < 120 {
        return 100.0;
    }

    // 一阶正差分构造脉冲起振包络
    let mut onset = Vec::with_capacity(energies.len());
    onset.push(0.0f32);
    for i in 1..energies.len() {
        onset.push((energies[i] - energies[i - 1]).max(0.0));
    }

    let min_lag = ((60.0 / 176.0) * env_rate).round() as usize;
    let max_lag = ((60.0 / 64.0) * env_rate).round() as usize;
    let max_lag = max_lag.min(onset.len() / 2);
    if min_lag >= max_lag {
        return 100.0;
    }

    let mut best_lag = min_lag;
    let mut best_corr = -1.0f64;
    for lag in min_lag..=max_lag {
        let mut corr = 0.0f64;
        let len = onset.len() - lag;
        for i in 0..len {
            corr += (onset[i] as f64) * (onset[i + lag] as f64);
        }
        let norm_corr = corr / (len as f64);
        if norm_corr > best_corr {
            best_corr = norm_corr;
            best_lag = lag;
        }
    }

    if best_corr <= 1e-8 {
        return 96.0;
    }
    let mut bpm = 60.0 * env_rate / best_lag as f32;
    while bpm < 68.0 {
        bpm *= 2.0;
    }
    while bpm > 172.0 {
        bpm /= 2.0;
    }
    (bpm * 10.0).round() / 10.0
}

/// 在后台线程中增量分析尚未提取声学特征的曲目
pub fn run_background_analysis<F>(
    db: &LibraryDb,
    running_flag: Arc<AtomicBool>,
    mut on_progress: F,
) where
    F: FnMut(AnalysisProgress),
{
    let Ok(pending) = db.get_unanalyzed_tracks() else {
        running_flag.store(false, Ordering::SeqCst);
        return;
    };
    let total = pending.len();
    if total == 0 {
        on_progress(AnalysisProgress {
            phase: "done".into(),
            analyzed: 0,
            total: 0,
            current_title: String::new(),
        });
        running_flag.store(false, Ordering::SeqCst);
        return;
    }

    for (idx, track) in pending.iter().enumerate() {
        on_progress(AnalysisProgress {
            phase: "analyzing".into(),
            analyzed: idx,
            total,
            current_title: track.title.clone(),
        });
        if let Ok(feat) = extract_acoustic_features(track) {
            let _ = db.upsert_track_features(&feat);
        }
        // 礼让实时播放与磁盘 I/O
        std::thread::sleep(std::time::Duration::from_millis(60));
    }

    on_progress(AnalysisProgress {
        phase: "done".into(),
        analyzed: total,
        total,
        current_title: String::new(),
    });
    running_flag.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_acoustic_bpm_and_brightness_estimation() {
        // 1. 合成 120 BPM（每 0.5 秒一次强鼓点包络）+ 明亮高频泛音 vs 温暖低频
        let sr = 44_100u32;
        let dur_sec = 8usize;
        let total = sr as usize * dur_sec;
        let mut bright_120 = vec![0.0f32; total];
        let mut warm_slow = vec![0.0f32; total];

        for i in 0..total {
            let t = i as f32 / sr as f32;
            let beat_phase = t % 0.5; // 120 BPM = 0.5s/beat
            let env = (-beat_phase * 18.0).exp();
            bright_120[i] = env * (0.4 * (2.0 * std::f32::consts::PI * 3500.0 * t).sin());

            let slow_phase = t % 0.75; // 80 BPM
            let slow_env = (-slow_phase * 14.0).exp();
            warm_slow[i] = slow_env * (0.5 * (2.0 * std::f32::consts::PI * 110.0 * t).sin());
        }

        let feat_bright = analyze_mono_pcm(1, &bright_120, sr);
        let feat_warm = analyze_mono_pcm(2, &warm_slow, sr);

        assert!(
            (feat_bright.bpm - 120.0).abs() <= 4.0,
            "120 BPM 脉冲估测偏差过大: {}",
            feat_bright.bpm
        );
        assert!(
            feat_bright.brightness > feat_warm.brightness + 0.3,
            "高频明亮度应明显高于低频: {} vs {}",
            feat_bright.brightness,
            feat_warm.brightness
        );
        assert!(
            feat_warm.warmth > feat_bright.warmth + 0.2,
            "低频温暖度应明显高于高频: {} vs {}",
            feat_warm.warmth,
            feat_bright.warmth
        );
    }
}
