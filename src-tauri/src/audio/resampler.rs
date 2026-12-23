use crate::audio::SampleBuffer;
use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

/// 64-bit 高精度 Kaiser Sinc 重采样器（仅在硬件不支持源采样率或共享模式不匹配时启用）
pub struct HighResResampler {
    inner: SincFixedIn<f64>,
    channels: usize,
    chunk_size: usize,
    in_buf: Vec<Vec<f64>>,
    pending: Vec<Vec<f64>>,
}

impl HighResResampler {
    pub fn new(src_rate: u32, dst_rate: u32, channels: usize) -> Result<Self, String> {
        let chunk_size = 1024usize;
        let params = SincInterpolationParameters {
            sinc_len: 256,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 256,
            window: WindowFunction::BlackmanHarris2,
        };
        let ratio = dst_rate as f64 / src_rate as f64;
        let inner = SincFixedIn::<f64>::new(ratio, 2.0, params, chunk_size, channels)
            .map_err(|e| format!("初始化 Rubato 重采样器失败: {e}"))?;
        let in_buf = vec![Vec::with_capacity(chunk_size); channels];
        let pending = vec![Vec::new(); channels];
        Ok(Self {
            inner,
            channels,
            chunk_size,
            in_buf,
            pending,
        })
    }

    pub fn process_buffer(&mut self, buf: &SampleBuffer) -> Result<Vec<f64>, String> {
        let ch = self.channels;
        match buf {
            SampleBuffer::I16(v) => {
                for frame in v.chunks_exact(ch) {
                    for c in 0..ch {
                        self.pending[c].push(frame[c] as f64 / 32768.0);
                    }
                }
            }
            SampleBuffer::I24In32(v) => {
                for frame in v.chunks_exact(ch) {
                    for c in 0..ch {
                        self.pending[c].push(frame[c] as f64 / 8388608.0);
                    }
                }
            }
            SampleBuffer::I32(v) => {
                for frame in v.chunks_exact(ch) {
                    for c in 0..ch {
                        self.pending[c].push(frame[c] as f64 / 2147483648.0);
                    }
                }
            }
            SampleBuffer::F32(v) => {
                for frame in v.chunks_exact(ch) {
                    for c in 0..ch {
                        self.pending[c].push(frame[c] as f64);
                    }
                }
            }
        }

        let mut interleaved_out = Vec::new();
        while self.pending[0].len() >= self.chunk_size {
            for c in 0..ch {
                self.in_buf[c].clear();
                self.in_buf[c].extend(self.pending[c].drain(..self.chunk_size));
            }
            let out = self
                .inner
                .process(&self.in_buf, None)
                .map_err(|e| format!("重采样处理失败: {e}"))?;
            let out_frames = out[0].len();
            interleaved_out.reserve(out_frames * ch);
            for f in 0..out_frames {
                for c in 0..ch {
                    interleaved_out.push(out[c][f]);
                }
            }
        }
        Ok(interleaved_out)
    }

    /// 冲刷尾帧（切歌或到达 EOF 时调用）
    pub fn flush(&mut self) -> Result<Vec<f64>, String> {
        if self.pending[0].is_empty() {
            return Ok(Vec::new());
        }
        let rem = self.pending[0].len();
        for c in 0..self.channels {
            self.in_buf[c].clear();
            self.in_buf[c].extend(self.pending[c].drain(..));
            self.in_buf[c].resize(self.chunk_size, 0.0);
        }
        let out = self
            .inner
            .process_partial(Some(&self.in_buf), None)
            .map_err(|e| format!("重采样尾帧冲刷失败: {e}"))?;
        let approx_frames = ((rem as f64 / self.chunk_size as f64) * out[0].len() as f64)
            .ceil() as usize;
        let take = approx_frames.min(out[0].len());
        let mut interleaved_out = Vec::with_capacity(take * self.channels);
        for f in 0..take {
            for c in 0..self.channels {
                interleaved_out.push(out[c][f]);
            }
        }
        Ok(interleaved_out)
    }
}
