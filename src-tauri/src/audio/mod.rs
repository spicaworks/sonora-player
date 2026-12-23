pub mod analyzer;
pub mod controller;
pub mod decoder;
pub mod dsd;
pub mod features;
pub mod resampler;
pub mod ring_buffer;
pub mod wasapi_engine;

use serde::{Deserialize, Serialize};

/// 无损原始采样缓冲区（按整数/浮点原生格式区分，保证 Bit-Perfect）
#[derive(Debug, Clone)]
pub enum SampleBuffer {
    I16(Vec<i16>),
    /// 有符号 24-bit 值存储在低 24 位（符号扩展至 i32），送往 WASAPI 24-in-32 时左移 8 位
    I24In32(Vec<i32>),
    I32(Vec<i32>),
    F32(Vec<f32>),
}

impl SampleBuffer {
    pub fn frame_count(&self, channels: usize) -> usize {
        if channels == 0 {
            return 0;
        }
        match self {
            Self::I16(v) => v.len() / channels,
            Self::I24In32(v) => v.len() / channels,
            Self::I32(v) => v.len() / channels,
            Self::F32(v) => v.len() / channels,
        }
    }

    pub fn is_empty(&self) -> bool {
        match self {
            Self::I16(v) => v.is_empty(),
            Self::I24In32(v) => v.is_empty(),
            Self::I32(v) => v.is_empty(),
            Self::F32(v) => v.is_empty(),
        }
    }

    pub fn bit_depth(&self) -> u32 {
        match self {
            Self::I16(_) => 16,
            Self::I24In32(_) => 24,
            Self::I32(_) => 32,
            Self::F32(_) => 32,
        }
    }

    pub fn truncate_frames(&mut self, max_frames: usize, channels: usize) {
        let max_samples = max_frames.saturating_mul(channels);
        match self {
            Self::I16(v) => v.truncate(max_samples),
            Self::I24In32(v) => v.truncate(max_samples),
            Self::I32(v) => v.truncate(max_samples),
            Self::F32(v) => v.truncate(max_samples),
        }
    }

    /// 转换为归一化 f32（仅用于共享模式、重采样前级、非破坏性电平分析与防爆音微淡入淡出）
    pub fn to_f32_interleaved(&self) -> Vec<f32> {
        match self {
            Self::I16(v) => v.iter().map(|&s| s as f32 / 32768.0).collect(),
            Self::I24In32(v) => v.iter().map(|&s| s as f32 / 8388608.0).collect(),
            Self::I32(v) => v.iter().map(|&s| (s as f64 / 2147483648.0) as f32).collect(),
            Self::F32(v) => v.clone(),
        }
    }
}

/// 信号链路单级状态
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalStage {
    pub kind: String,
    pub title: String,
    pub detail: String,
    /// "bit_perfect" | "high_res" | "processed" | "shared"
    pub status: String,
}

/// 完整信号链路透视
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignalPath {
    /// "bit_perfect" | "high_res" | "processed" | "shared" | "idle"
    pub quality: String,
    pub summary_badge: String,
    pub stages: Vec<SignalStage>,
}

impl Default for SignalPath {
    fn default() -> Self {
        Self {
            quality: "idle".to_string(),
            summary_badge: "IDLE".to_string(),
            stages: Vec::new(),
        }
    }
}

/// 音频输出设备信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub supports_hardware_volume: bool,
}

/// 实时电平与频谱帧
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeterFrame {
    pub left_rms_db: f32,
    pub right_rms_db: f32,
    pub left_peak_db: f32,
    pub right_peak_db: f32,
    pub clipped: bool,
    pub spectrum: Vec<f32>,
}
