use crate::audio::MeterFrame;
use crossbeam_channel::{bounded, Receiver, Sender};
use rustfft::{num_complex::Complex, FftPlanner};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const FFT_SIZE: usize = 2048;
const SPECTRUM_BANDS: usize = 48;

pub struct MeterSampleChunk {
    pub samples_interleaved: Vec<f32>,
    pub channels: usize,
    pub sample_rate: u32,
}

#[derive(Clone)]
pub struct AudioAnalyzer {
    tx: Sender<MeterSampleChunk>,
    active: Arc<AtomicBool>,
    ui_visible: Arc<AtomicBool>,
}

impl AudioAnalyzer {
    pub fn spawn<F>(on_frame: F) -> Self
    where
        F: Fn(MeterFrame) + Send + Sync + 'static,
    {
        // 严格有界队列，音频渲染线程仅使用 try_send，永不阻塞
        let (tx, rx) = bounded::<MeterSampleChunk>(8);
        let active = Arc::new(AtomicBool::new(false));
        let ui_visible = Arc::new(AtomicBool::new(false));
        let active_flag = Arc::clone(&active);
        let vis_flag = Arc::clone(&ui_visible);

        thread::Builder::new()
            .name("sonora-analyzer".into())
            .spawn(move || run_analyzer_loop(rx, active_flag, vis_flag, on_frame))
            .ok();

        Self {
            tx,
            active,
            ui_visible,
        }
    }

    pub fn set_active(&self, is_active: bool) {
        self.active.store(is_active, Ordering::Relaxed);
    }

    pub fn set_ui_visible(&self, visible: bool) {
        self.ui_visible.store(visible, Ordering::Relaxed);
    }

    pub fn is_ui_visible(&self) -> bool {
        self.ui_visible.load(Ordering::Relaxed)
    }

    pub fn push_samples(&self, samples_interleaved: Vec<f32>, channels: usize, sample_rate: u32) {
        if !self.ui_visible.load(Ordering::Relaxed) {
            return;
        }
        let _ = self.tx.try_send(MeterSampleChunk {
            samples_interleaved,
            channels,
            sample_rate,
        });
    }
}

fn run_analyzer_loop<F>(
    rx: Receiver<MeterSampleChunk>,
    active: Arc<AtomicBool>,
    ui_visible: Arc<AtomicBool>,
    on_frame: F,
) where
    F: Fn(MeterFrame) + Send + Sync + 'static,
{
    let mut ring = vec![0.0f32; FFT_SIZE];
    let mut ring_pos = 0usize;
    let mut sample_rate = 44_100u32;

    let hann: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / FFT_SIZE as f32).cos()))
        .collect();
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FFT_SIZE);
    let mut fft_buf = vec![Complex::new(0.0f32, 0.0f32); FFT_SIZE];

    let mut smooth_bands = vec![0.0f32; SPECTRUM_BANDS];
    let mut smooth_l_rms = -90.0f32;
    let mut smooth_r_rms = -90.0f32;
    let mut hold_l_peak = -90.0f32;
    let mut hold_r_peak = -90.0f32;
    let mut last_emit = Instant::now();
    let mut silent_ticks = 0u32;

    loop {
        let chunk = match rx.recv_timeout(Duration::from_millis(22)) {
            Ok(c) => Some(c),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => None,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };

        let mut inst_l_sq = 0.0f64;
        let mut inst_r_sq = 0.0f64;
        let mut inst_l_pk = 0.0f32;
        let mut inst_r_pk = 0.0f32;
        let mut frame_cnt = 0usize;
        let mut clipped = false;

        if let Some(c) = chunk {
            sample_rate = c.sample_rate.max(8000);
            let ch = c.channels.max(1);
            for frame in c.samples_interleaved.chunks_exact(ch) {
                let l = frame[0];
                let r = if ch >= 2 { frame[1] } else { l };
                let al = l.abs();
                let ar = r.abs();
                if al >= 0.9999 || ar >= 0.9999 {
                    clipped = true;
                }
                inst_l_pk = inst_l_pk.max(al);
                inst_r_pk = inst_r_pk.max(ar);
                inst_l_sq += (l as f64) * (l as f64);
                inst_r_sq += (r as f64) * (r as f64);
                frame_cnt += 1;

                ring[ring_pos] = 0.5 * (l + r);
                ring_pos = (ring_pos + 1) % FFT_SIZE;
            }
        }

        if last_emit.elapsed() < Duration::from_millis(20) {
            continue;
        }
        last_emit = Instant::now();

        if !ui_visible.load(Ordering::Relaxed) {
            continue;
        }

        let is_playing = active.load(Ordering::Relaxed);
        if !is_playing && frame_cnt == 0 {
            // 暂停后平稳衰减至寂静，归零后停止发送节省 CPU
            let all_quiet = smooth_bands.iter().all(|&v| v < 0.005)
                && smooth_l_rms <= -89.0
                && smooth_r_rms <= -89.0;
            if all_quiet {
                if silent_ticks == 0 {
                    on_frame(MeterFrame {
                        left_rms_db: -90.0,
                        right_rms_db: -90.0,
                        left_peak_db: -90.0,
                        right_peak_db: -90.0,
                        clipped: false,
                        spectrum: vec![0.0; SPECTRUM_BANDS],
                    });
                }
                silent_ticks = silent_ticks.saturating_add(1);
                continue;
            }
        }
        silent_ticks = 0;

        if frame_cnt > 0 {
            let l_rms_db = amp_to_db((inst_l_sq / frame_cnt as f64).sqrt() as f32);
            let r_rms_db = amp_to_db((inst_r_sq / frame_cnt as f64).sqrt() as f32);
            let l_pk_db = amp_to_db(inst_l_pk);
            let r_pk_db = amp_to_db(inst_r_pk);

            smooth_l_rms = smooth_l_rms * 0.45 + l_rms_db * 0.55;
            smooth_r_rms = smooth_r_rms * 0.45 + r_rms_db * 0.55;
            hold_l_peak = (hold_l_peak - 0.6).max(l_pk_db);
            hold_r_peak = (hold_r_peak - 0.6).max(r_pk_db);

            for i in 0..FFT_SIZE {
                let s = ring[(ring_pos + i) % FFT_SIZE];
                fft_buf[i] = Complex::new(s * hann[i], 0.0);
            }
            fft.process(&mut fft_buf);

            let nyquist = sample_rate as f32 / 2.0;
            let max_freq = nyquist.min(20_000.0);
            let min_freq = 24.0f32;
            let bin_hz = sample_rate as f32 / FFT_SIZE as f32;

            for b in 0..SPECTRUM_BANDS {
                let f0 = min_freq * (max_freq / min_freq).powf(b as f32 / SPECTRUM_BANDS as f32);
                let f1 =
                    min_freq * (max_freq / min_freq).powf((b + 1) as f32 / SPECTRUM_BANDS as f32);
                let idx0 = ((f0 / bin_hz).floor() as usize).clamp(1, FFT_SIZE / 2 - 1);
                let idx1 = ((f1 / bin_hz).ceil() as usize).clamp(idx0 + 1, FFT_SIZE / 2);

                let mut peak_mag = 0.0f32;
                for k in idx0..idx1 {
                    let m = fft_buf[k].norm() / (FFT_SIZE as f32 * 0.25);
                    if m > peak_mag {
                        peak_mag = m;
                    }
                }
                let db = amp_to_db(peak_mag);
                let norm = ((db + 72.0) / 72.0).clamp(0.0, 1.0);
                if norm >= smooth_bands[b] {
                    smooth_bands[b] = smooth_bands[b] * 0.25 + norm * 0.75;
                } else {
                    smooth_bands[b] = (smooth_bands[b] * 0.88).max(norm);
                }
            }
        } else {
            smooth_l_rms = (smooth_l_rms - 3.0).max(-90.0);
            smooth_r_rms = (smooth_r_rms - 3.0).max(-90.0);
            hold_l_peak = (hold_l_peak - 2.0).max(-90.0);
            hold_r_peak = (hold_r_peak - 2.0).max(-90.0);
            for b in &mut smooth_bands {
                *b *= 0.82;
            }
        }

        on_frame(MeterFrame {
            left_rms_db: smooth_l_rms,
            right_rms_db: smooth_r_rms,
            left_peak_db: hold_l_peak,
            right_peak_db: hold_r_peak,
            clipped,
            spectrum: smooth_bands.clone(),
        });
    }
}

fn amp_to_db(amp: f32) -> f32 {
    if amp <= 1e-5 {
        -90.0
    } else {
        (20.0 * amp.log10()).clamp(-90.0, 0.0)
    }
}
