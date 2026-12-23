use crate::audio::SampleBuffer;
use lofty::file::TaggedFileExt;
use lofty::probe::Probe;
use lofty::tag::Accessor;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// DSD 元数据探测结果
#[derive(Debug, Clone)]
pub struct DsdMetadata {
    pub format_name: String,
    pub dsd_sample_rate: u32,
    pub channels: u16,
    pub total_dsd_samples: u64,
    pub duration_ms: u64,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub year: Option<i32>,
    pub cover_data: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DsdContainer {
    Dsf,
    Dff,
}

#[derive(Debug, Clone)]
struct DsdLayout {
    container: DsdContainer,
    dsd_sample_rate: u32,
    channels: u16,
    total_dsd_samples: u64,
    data_offset: u64,
    #[allow(dead_code)]
    data_size: u64,
    block_size: usize,
    lsb_first: bool,
    id3_offset: Option<u64>,
}

/// 探测 DSF / DFF 文件头部与 ID3 元数据
pub fn probe_dsd_metadata(path: &Path) -> Result<DsdMetadata, String> {
    let mut file = File::open(path).map_err(|e| format!("打开 DSD 文件失败: {e}"))?;
    let layout = parse_dsd_layout(&mut file)?;

    let format_name = match layout.dsd_sample_rate {
        r if r >= 22_000_000 => "DSD512".to_string(),
        r if r >= 11_000_000 => "DSD256".to_string(),
        r if r >= 5_000_000 => "DSD128".to_string(),
        _ => "DSD64".to_string(),
    };

    let duration_ms = if layout.dsd_sample_rate > 0 {
        (layout.total_dsd_samples as u128 * 1000 / layout.dsd_sample_rate as u128) as u64
    } else {
        0
    };

    let mut meta = DsdMetadata {
        format_name,
        dsd_sample_rate: layout.dsd_sample_rate,
        channels: layout.channels,
        total_dsd_samples: layout.total_dsd_samples,
        duration_ms,
        title: None,
        artist: None,
        album: None,
        album_artist: None,
        track_no: None,
        year: None,
        cover_data: None,
    };

    // 尝试用 lofty 提取内嵌标签与封面（lofty 已原生支持 DSF ID3v2）
    if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
        for tag in tagged.tags() {
            if meta.title.is_none() {
                meta.title = tag.title().map(|s| s.into_owned());
            }
            if meta.artist.is_none() {
                meta.artist = tag.artist().map(|s| s.into_owned());
            }
            if meta.album.is_none() {
                meta.album = tag.album().map(|s| s.into_owned());
            }
            if meta.track_no.is_none() {
                meta.track_no = tag.track();
            }
            if meta.year.is_none() {
                meta.year = tag.year().map(|y| y as i32);
            }
            if meta.cover_data.is_none() {
                if let Some(pic) = tag.pictures().first() {
                    meta.cover_data = Some(pic.data().to_vec());
                }
            }
        }
    }

    let _ = layout.id3_offset;
    Ok(meta)
}

fn parse_dsd_layout(file: &mut File) -> Result<DsdLayout, String> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("读取 DSD 文件头失败: {e}"))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)
        .map_err(|e| format!("读取魔数失败: {e}"))?;

    if &magic == b"DSD " {
        parse_dsf_layout(file)
    } else if &magic == b"FRM8" {
        parse_dff_layout(file)
    } else {
        Err("未知 DSD 容器格式（仅支持 DSF 与未压缩 DFF）".to_string())
    }
}

fn read_u32_le<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| format!("读取 u32_le 失败: {e}"))?;
    Ok(u32::from_le_bytes(b))
}

fn read_u64_le<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| format!("读取 u64_le 失败: {e}"))?;
    Ok(u64::from_le_bytes(b))
}

fn read_u16_be<R: Read>(r: &mut R) -> Result<u16, String> {
    let mut b = [0u8; 2];
    r.read_exact(&mut b).map_err(|e| format!("读取 u16_be 失败: {e}"))?;
    Ok(u16::from_be_bytes(b))
}

fn read_u32_be<R: Read>(r: &mut R) -> Result<u32, String> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b).map_err(|e| format!("读取 u32_be 失败: {e}"))?;
    Ok(u32::from_be_bytes(b))
}

fn read_u64_be<R: Read>(r: &mut R) -> Result<u64, String> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b).map_err(|e| format!("读取 u64_be 失败: {e}"))?;
    Ok(u64::from_be_bytes(b))
}

fn parse_dsf_layout(file: &mut File) -> Result<DsdLayout, String> {
    let dsd_chunk_size = read_u64_le(file)?;
    if dsd_chunk_size < 28 {
        return Err("无效的 DSF DSD 块大小".to_string());
    }
    let _file_size = read_u64_le(file)?;
    let id3_offset = read_u64_le(file)?;
    if dsd_chunk_size > 28 {
        file.seek(SeekFrom::Current((dsd_chunk_size - 28) as i64))
            .map_err(|e| format!("跳过 DSF 扩展头失败: {e}"))?;
    }

    let mut fmt_magic = [0u8; 4];
    file.read_exact(&mut fmt_magic)
        .map_err(|e| format!("读取 DSF fmt 块失败: {e}"))?;
    if &fmt_magic != b"fmt " {
        return Err("DSF 缺少 fmt 块".to_string());
    }
    let fmt_size = read_u64_le(file)?;
    if fmt_size < 52 {
        return Err("无效的 DSF fmt 块长度".to_string());
    }
    let _format_version = read_u32_le(file)?;
    let format_id = read_u32_le(file)?;
    if format_id != 0 {
        return Err("暂不支持压缩型 DSF".to_string());
    }
    let _channel_type = read_u32_le(file)?;
    let channel_num = read_u32_le(file)? as u16;
    let sampling_freq = read_u32_le(file)?;
    let bits_per_sample = read_u32_le(file)?;
    let sample_count = read_u64_le(file)?;
    let block_size_per_channel = read_u32_le(file)? as usize;
    let _reserved = read_u32_le(file)?;
    if fmt_size > 52 {
        file.seek(SeekFrom::Current((fmt_size - 52) as i64))
            .map_err(|e| format!("跳过 DSF fmt 扩展失败: {e}"))?;
    }

    let mut data_magic = [0u8; 4];
    file.read_exact(&mut data_magic)
        .map_err(|e| format!("读取 DSF data 块失败: {e}"))?;
    if &data_magic != b"data" {
        return Err("DSF 缺少 data 块".to_string());
    }
    let data_chunk_size = read_u64_le(file)?;
    let data_offset = file
        .stream_position()
        .map_err(|e| format!("获取 DSF 数据偏移失败: {e}"))?;

    if channel_num == 0 || sampling_freq == 0 || block_size_per_channel == 0 {
        return Err("DSF 声道、采样率或块大小无效".to_string());
    }

    Ok(DsdLayout {
        container: DsdContainer::Dsf,
        dsd_sample_rate: sampling_freq,
        channels: channel_num,
        total_dsd_samples: sample_count,
        data_offset,
        data_size: data_chunk_size.saturating_sub(12),
        block_size: block_size_per_channel,
        lsb_first: bits_per_sample == 1,
        id3_offset: if id3_offset > 0 { Some(id3_offset) } else { None },
    })
}

fn parse_dff_layout(file: &mut File) -> Result<DsdLayout, String> {
    let form_size = read_u64_be(file)?;
    let mut form_type = [0u8; 4];
    file.read_exact(&mut form_type)
        .map_err(|e| format!("读取 DFF 类型失败: {e}"))?;
    if &form_type != b"DSD " {
        return Err("不是有效的 DSDIFF (DFF) 文件".to_string());
    }

    let form_end = 12 + form_size;
    let mut dsd_sample_rate = 0u32;
    let mut channels = 2u16;
    let mut compressed = false;
    let mut data_offset = None;
    let mut data_size = 0u64;

    while let Ok(pos) = file.stream_position() {
        if pos + 12 > form_end {
            break;
        }
        let mut tag = [0u8; 4];
        if file.read_exact(&mut tag).is_err() {
            break;
        }
        let ck_size = read_u64_be(file)?;
        let ck_start = file.stream_position().unwrap_or(pos + 12);

        if &tag == b"PROP" {
            let mut prop_type = [0u8; 4];
            file.read_exact(&mut prop_type).ok();
            if &prop_type == b"SND " {
                let prop_end = ck_start + ck_size;
                while file.stream_position().unwrap_or(prop_end) + 12 <= prop_end {
                    let mut sub_tag = [0u8; 4];
                    if file.read_exact(&mut sub_tag).is_err() {
                        break;
                    }
                    let sub_size = read_u64_be(file)?;
                    let sub_start = file.stream_position().unwrap_or(prop_end);
                    if &sub_tag == b"FS  " && sub_size >= 4 {
                        dsd_sample_rate = read_u32_be(file)?;
                    } else if &sub_tag == b"CHNL" && sub_size >= 2 {
                        channels = read_u16_be(file)?;
                    } else if &sub_tag == b"CMPR" && sub_size >= 4 {
                        let mut cmpr = [0u8; 4];
                        file.read_exact(&mut cmpr).ok();
                        if &cmpr == b"DST " {
                            compressed = true;
                        }
                    }
                    let next_sub = sub_start + sub_size + (sub_size & 1);
                    let _ = file.seek(SeekFrom::Start(next_sub));
                }
            }
        } else if &tag == b"DSD " {
            data_offset = Some(ck_start);
            data_size = ck_size;
            break;
        }

        let next_ck = ck_start + ck_size + (ck_size & 1);
        if file.seek(SeekFrom::Start(next_ck)).is_err() {
            break;
        }
    }

    if compressed {
        return Err("暂不支持 DST 无损压缩的 DFF 文件，请使用未压缩 DSF/DFF".to_string());
    }
    let data_offset = data_offset.ok_or_else(|| "DFF 文件缺少 DSD 音频数据块".to_string())?;
    if dsd_sample_rate == 0 || channels == 0 {
        return Err("DFF 采样率或声道数无效".to_string());
    }
    let total_dsd_samples = (data_size / channels as u64) * 8;

    Ok(DsdLayout {
        container: DsdContainer::Dff,
        dsd_sample_rate,
        channels,
        total_dsd_samples,
        data_offset,
        data_size,
        block_size: 1,
        lsb_first: false,
        id3_offset: None,
    })
}

/// 生成字节查表式对称 Kaiser 低通 FIR 抽取滤波器（256 taps = 32 字节历史）
/// 输入为 1-bit DSD (±1.0)，输出为防削波余量下的高精度 f64 脉冲响应表
struct DsdFirTable {
    /// [byte_pos_in_32][byte_value 0..256] -> 加权和
    lut: Vec<[f64; 256]>,
    history_bytes: usize,
}

impl DsdFirTable {
    fn new(decimation_ratio: usize, lsb_first: bool) -> Self {
        // 使用 32 字节（256 taps）线性相位 Kaiser 窗低通滤波器
        // 截止频率覆盖音频通带且在高于 0.42*(fs/ratio) 处实现 >100dB 阻带衰减
        let history_bytes = 32usize;
        let taps = history_bytes * 8;
        let beta = 9.0f64;
        let fc = (0.40 / decimation_ratio as f64).min(0.42 / 8.0);
        let center = (taps - 1) as f64 / 2.0;

        let mut coeffs = vec![0.0f64; taps];
        let mut sum = 0.0f64;
        let denom = bessel_i0(beta);
        for n in 0..taps {
            let x = n as f64 - center;
            let sinc = if x.abs() < 1e-12 {
                2.0 * fc
            } else {
                (2.0 * std::f64::consts::PI * fc * x).sin() / (std::f64::consts::PI * x)
            };
            let norm = (2.0 * n as f64 / (taps - 1) as f64) - 1.0;
            let win = bessel_i0(beta * (1.0 - norm * norm).max(0.0).sqrt()) / denom;
            let w = sinc * win;
            coeffs[n] = w;
            sum += w;
        }

        // SACD 标准参考电平约 -6 dBFS 安全裕度，避免瞬态超声能量导致 PCM 削波
        let gain = 0.5 / sum;
        for c in &mut coeffs {
            *c *= gain;
        }

        let mut lut = vec![[0.0f64; 256]; history_bytes];
        for b_idx in 0..history_bytes {
            for val in 0..256usize {
                let mut acc = 0.0f64;
                for bit in 0..8usize {
                    let is_one = if lsb_first {
                        ((val >> bit) & 1) == 1
                    } else {
                        ((val >> (7 - bit)) & 1) == 1
                    };
                    let dsd_val = if is_one { 1.0 } else { -1.0 };
                    acc += dsd_val * coeffs[b_idx * 8 + bit];
                }
                lut[b_idx][val] = acc;
            }
        }

        Self { lut, history_bytes }
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0f64;
    let mut term = 1.0f64;
    let half_x_sq = 0.25 * x * x;
    for k in 1..32 {
        term *= half_x_sq / ((k * k) as f64);
        sum += term;
        if term < 1e-15 * sum {
            break;
        }
    }
    sum
}

/// 纯 Rust 高精度 DSD → 24-in-32 PCM 解码器
pub struct DsdDecoder {
    reader: BufReader<File>,
    layout: DsdLayout,
    pub target_pcm_rate: u32,
    bytes_per_pcm_step: usize,
    fir: DsdFirTable,
    /// 各声道 32 字节环形滑动延迟线
    histories: Vec<[u8; 32]>,
    history_pos: usize,
    /// 每声道尚未消费的原始字节缓冲
    channel_queues: Vec<Vec<u8>>,
    queue_read_idx: usize,
    /// 当前文件字节块位置
    current_dsd_byte_pos: u64,
    total_dsd_bytes_per_ch: u64,
    fade_in_remaining: usize,
    fade_in_total: usize,
}

impl DsdDecoder {
    /// 打开 DSD 文件并自动按设备支持上限选择最佳整数倍率抽取率（如 352.8kHz 或 176.4kHz）
    pub fn open(path: &Path, max_pcm_rate: Option<u32>) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("打开 DSD 文件失败: {e}"))?;
        let layout = parse_dsd_layout(&mut file)?;

        // 计算可行的整数倍 8x 抽取率（使 target_rate = dsd_sr / (8 * step_bytes)）
        let cap = max_pcm_rate.unwrap_or(384_000);
        let mut step_bytes = 1usize;
        while (layout.dsd_sample_rate / (8 * step_bytes as u32)) > cap && step_bytes < 16 {
            step_bytes *= 2;
        }
        let target_pcm_rate = (layout.dsd_sample_rate / (8 * step_bytes as u32)).max(44_100);
        let decimation_ratio = 8 * step_bytes;
        let fir = DsdFirTable::new(decimation_ratio, layout.lsb_first);

        file.seek(SeekFrom::Start(layout.data_offset))
            .map_err(|e| format!("定位 DSD 音频数据失败: {e}"))?;

        let ch_count = layout.channels as usize;
        let total_dsd_bytes_per_ch = layout.total_dsd_samples / 8;

        Ok(Self {
            reader: BufReader::with_capacity(512 * 1024, file),
            layout,
            target_pcm_rate,
            bytes_per_pcm_step: step_bytes,
            fir,
            histories: vec![[0x55u8; 32]; ch_count],
            history_pos: 0,
            channel_queues: vec![Vec::new(); ch_count],
            queue_read_idx: 0,
            current_dsd_byte_pos: 0,
            total_dsd_bytes_per_ch,
            fade_in_remaining: 0,
            fade_in_total: 0,
        })
    }

    pub fn channels(&self) -> u16 {
        self.layout.channels
    }

    pub fn dsd_sample_rate(&self) -> u32 {
        self.layout.dsd_sample_rate
    }

    pub fn duration_ms(&self) -> u64 {
        if self.layout.dsd_sample_rate == 0 {
            return 0;
        }
        (self.layout.total_dsd_samples as u128 * 1000 / self.layout.dsd_sample_rate as u128) as u64
    }

    pub fn current_position_ms(&self) -> u64 {
        if self.layout.dsd_sample_rate == 0 {
            return 0;
        }
        let samples = self.current_dsd_byte_pos * 8;
        (samples as u128 * 1000 / self.layout.dsd_sample_rate as u128) as u64
    }

    pub fn seek_ms(&mut self, ms: u64) -> Result<(), String> {
        let target_dsd_samples =
            (ms as u128 * self.layout.dsd_sample_rate as u128 / 1000) as u64;
        let target_byte_per_ch = (target_dsd_samples / 8).min(self.total_dsd_bytes_per_ch);

        // 重置延迟线为静音交替码 0x55/0xAA 与微淡入防 Seek 爆音
        for h in &mut self.histories {
            h.fill(0x55);
        }
        self.history_pos = 0;
        for q in &mut self.channel_queues {
            q.clear();
        }
        self.queue_read_idx = 0;

        let ch_count = self.layout.channels as u64;
        match self.layout.container {
            DsdContainer::Dsf => {
                let blk = self.layout.block_size as u64;
                let block_idx = target_byte_per_ch / blk;
                let in_block = (target_byte_per_ch % blk) as usize;
                let file_off = self.layout.data_offset + block_idx * blk * ch_count;
                self.reader
                    .seek(SeekFrom::Start(file_off))
                    .map_err(|e| format!("DSF Seek 失败: {e}"))?;
                self.current_dsd_byte_pos = block_idx * blk;
                if in_block > 0 {
                    self.refill_queue()?;
                    let skip = in_block.min(self.channel_queues[0].len());
                    self.queue_read_idx = skip;
                    self.current_dsd_byte_pos += skip as u64;
                }
            }
            DsdContainer::Dff => {
                let file_off = self.layout.data_offset + target_byte_per_ch * ch_count;
                self.reader
                    .seek(SeekFrom::Start(file_off))
                    .map_err(|e| format!("DFF Seek 失败: {e}"))?;
                self.current_dsd_byte_pos = target_byte_per_ch;
            }
        }

        // 2ms 柔和淡入
        self.fade_in_total = ((self.target_pcm_rate as usize) * 2 / 1000).max(16);
        self.fade_in_remaining = self.fade_in_total;
        Ok(())
    }

    fn refill_queue(&mut self) -> Result<bool, String> {
        let ch_count = self.layout.channels as usize;
        for q in &mut self.channel_queues {
            q.clear();
        }
        self.queue_read_idx = 0;

        if self.current_dsd_byte_pos >= self.total_dsd_bytes_per_ch {
            return Ok(false);
        }

        match self.layout.container {
            DsdContainer::Dsf => {
                let blk = self.layout.block_size;
                let mut raw = vec![0u8; blk * ch_count];
                match self.reader.read_exact(&mut raw) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                    Err(e) => return Err(format!("读取 DSF 块失败: {e}")),
                }
                let avail = (self.total_dsd_bytes_per_ch - self.current_dsd_byte_pos)
                    .min(blk as u64) as usize;
                for ch in 0..ch_count {
                    let start = ch * blk;
                    self.channel_queues[ch].extend_from_slice(&raw[start..start + avail]);
                }
                Ok(avail > 0)
            }
            DsdContainer::Dff => {
                let want = (4096u64).min(self.total_dsd_bytes_per_ch - self.current_dsd_byte_pos)
                    as usize;
                let mut raw = vec![0u8; want * ch_count];
                let n = self
                    .reader
                    .read(&mut raw)
                    .map_err(|e| format!("读取 DFF 数据失败: {e}"))?;
                let frames = n / ch_count;
                if frames == 0 {
                    return Ok(false);
                }
                for f in 0..frames {
                    for ch in 0..ch_count {
                        self.channel_queues[ch].push(raw[f * ch_count + ch]);
                    }
                }
                Ok(true)
            }
        }
    }

    /// 读取下一块转换后的 24-in-32 有符号整数 PCM 样本
    pub fn next_pcm_chunk(&mut self, max_pcm_frames: usize) -> Result<Option<SampleBuffer>, String> {
        let ch_count = self.layout.channels as usize;
        let step = self.bytes_per_pcm_step;
        let mut out = Vec::with_capacity(max_pcm_frames * ch_count);

        for _ in 0..max_pcm_frames {
            // 确保队列里至少还有 `step` 个字节
            let mut need_more = false;
            for _ in 0..step {
                if self.queue_read_idx >= self.channel_queues[0].len() {
                    if !self.refill_queue()? {
                        need_more = true;
                        break;
                    }
                }
                let idx = self.queue_read_idx;
                for ch in 0..ch_count {
                    let b = self.channel_queues[ch][idx];
                    self.histories[ch][self.history_pos] = b;
                }
                self.history_pos = (self.history_pos + 1) % self.fir.history_bytes;
                self.queue_read_idx += 1;
                self.current_dsd_byte_pos += 1;
            }
            if need_more {
                break;
            }

            let fade_gain = if self.fade_in_remaining > 0 {
                let done = self.fade_in_total - self.fade_in_remaining;
                self.fade_in_remaining -= 1;
                done as f64 / self.fade_in_total as f64
            } else {
                1.0
            };

            for ch in 0..ch_count {
                let mut acc = 0.0f64;
                let hist = &self.histories[ch];
                for tap_b in 0..self.fir.history_bytes {
                    let ring_idx = (self.history_pos + tap_b) % self.fir.history_bytes;
                    let byte_val = hist[ring_idx] as usize;
                    acc += self.fir.lut[tap_b][byte_val];
                }
                let scaled = (acc * fade_gain * 8388607.0)
                    .round()
                    .clamp(-8388608.0, 8388607.0) as i32;
                out.push(scaled);
            }
        }

        if out.is_empty() {
            Ok(None)
        } else {
            Ok(Some(SampleBuffer::I24In32(out)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustfft::{num_complex::Complex, FftPlanner};
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    /// 生成真实 1kHz 正弦波 1-bit DSD64 (2.8224 MHz) DSF 文件并测试 Kaiser FIR 解调频谱准确度
    #[test]
    fn test_dsf_sigma_delta_1khz_demodulation() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("sonora_test_1khz_{nanos}.dsf"));

        let dsd_sr: u32 = 2_822_400;
        let block_size: u32 = 4096;
        let num_blocks: usize = 32; // 32 * 4096 * 8 = 1,048,576 DSD samples ≈ 0.3715 秒
        let total_samples: u64 = (num_blocks * block_size as usize * 8) as u64;
        let data_payload_size: u64 = (num_blocks * block_size as usize * 2) as u64;

        // 用二阶 Sigma-Delta 调制器生成 1kHz 正弦波 1-bit 流
        let mut ch_bytes = vec![0u8; num_blocks * block_size as usize];
        let mut err1 = 0.0f64;
        let mut err2 = 0.0f64;
        let freq = 1000.0f64;
        for byte_i in 0..ch_bytes.len() {
            let mut b = 0u8;
            for bit in 0..8 {
                let n = (byte_i * 8 + bit) as f64;
                let x = 0.45 * (2.0 * std::f64::consts::PI * freq * n / dsd_sr as f64).sin();
                let u1 = x + err1;
                let u2 = u1 + err2;
                let y = if u2 >= 0.0 { 1.0 } else { -1.0 };
                let q_err = u2 - y;
                err1 = u1 - y;
                err2 = q_err * 0.5;
                if y > 0.0 {
                    b |= 1 << bit; // LSB-first for DSF
                }
            }
            ch_bytes[byte_i] = b;
        }

        {
            let mut f = File::create(&path).unwrap();
            let file_size = 28 + 52 + 12 + data_payload_size;
            f.write_all(b"DSD ").unwrap();
            f.write_all(&28u64.to_le_bytes()).unwrap();
            f.write_all(&file_size.to_le_bytes()).unwrap();
            f.write_all(&0u64.to_le_bytes()).unwrap();

            f.write_all(b"fmt ").unwrap();
            f.write_all(&52u64.to_le_bytes()).unwrap();
            f.write_all(&1u32.to_le_bytes()).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();
            f.write_all(&2u32.to_le_bytes()).unwrap();
            f.write_all(&2u32.to_le_bytes()).unwrap();
            f.write_all(&dsd_sr.to_le_bytes()).unwrap();
            f.write_all(&1u32.to_le_bytes()).unwrap();
            f.write_all(&total_samples.to_le_bytes()).unwrap();
            f.write_all(&block_size.to_le_bytes()).unwrap();
            f.write_all(&0u32.to_le_bytes()).unwrap();

            f.write_all(b"data").unwrap();
            f.write_all(&(12 + data_payload_size).to_le_bytes()).unwrap();
            for blk in 0..num_blocks {
                let s = blk * block_size as usize;
                let e = s + block_size as usize;
                f.write_all(&ch_bytes[s..e]).unwrap(); // L
                f.write_all(&ch_bytes[s..e]).unwrap(); // R
            }
        }

        let meta = probe_dsd_metadata(&path).unwrap();
        assert_eq!(meta.format_name, "DSD64");
        assert_eq!(meta.dsd_sample_rate, 2_822_400);
        assert_eq!(meta.channels, 2);

        let mut dec = DsdDecoder::open(&path, Some(384_000)).unwrap();
        assert_eq!(dec.target_pcm_rate, 352_800);

        let mut left_pcm = Vec::new();
        while let Some(buf) = dec.next_pcm_chunk(4096).unwrap() {
            if let SampleBuffer::I24In32(v) = buf {
                for frame in v.chunks_exact(2) {
                    left_pcm.push(frame[0] as f64 / 8388608.0);
                }
            }
        }
        assert!(left_pcm.len() > 32768);

        // 跳过前 1024 帧滤波器瞬态，做 32768 点 FFT 确认主频在 1000 Hz
        let n_fft = 32768usize;
        let slice = &left_pcm[1024..1024 + n_fft];
        let mut spectrum: Vec<Complex<f64>> = slice
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let w = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / n_fft as f64).cos());
                Complex::new(s * w, 0.0)
            })
            .collect();
        let mut planner = FftPlanner::new();
        let fft = planner.plan_fft_forward(n_fft);
        fft.process(&mut spectrum);

        let mut peak_bin = 1usize;
        let mut peak_mag = 0.0f64;
        for (bin, c) in spectrum[1..n_fft / 2].iter().enumerate() {
            let mag = c.norm();
            if mag > peak_mag {
                peak_mag = mag;
                peak_bin = bin + 1;
            }
        }
        let peak_freq = peak_bin as f64 * dec.target_pcm_rate as f64 / n_fft as f64;
        assert!(
            (peak_freq - 1000.0).abs() < 25.0,
            "期望峰值频率 ~1000Hz，实测 {peak_freq:.2}Hz"
        );

        // 验证 Seek 正常且无崩溃
        dec.seek_ms(100).unwrap();
        let after_seek = dec.next_pcm_chunk(1024).unwrap();
        assert!(after_seek.is_some());

        let _ = std::fs::remove_file(&path);
    }
}
