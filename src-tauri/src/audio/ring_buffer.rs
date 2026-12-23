use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

/// 跨实时音频线程的单生产者单消费者无锁音频帧环形缓冲区
///
/// 设计约束：
/// - 容量向上取整为 2 的幂（至少 1024 帧），利用掩码快速回绕；
/// - 仅在构造时分配一次内存，生产与消费全程零锁、零系统调用、零堆分配；
/// - 使用单调递增的 64 位帧计数 `write_frame` 与 `read_frame` 消除满/空歧义与 ABA。
struct AudioRingInner {
    buf: Box<[UnsafeCell<u8>]>,
    capacity_frames: usize,
    mask: usize,
    frame_bytes: usize,
    write_frame: AtomicU64,
    read_frame: AtomicU64,
}

pub struct AudioRingProducer {
    inner: Arc<AudioRingInner>,
}

pub struct AudioRingConsumer {
    inner: Arc<AudioRingInner>,
}

// 严格保证 AudioRingProducer 独占 write_frame 写权，AudioRingConsumer 独占 read_frame 写权
unsafe impl Send for AudioRingProducer {}
unsafe impl Send for AudioRingConsumer {}

/// 创建定长无锁 SPSC 音频帧环形缓冲区（`capacity_frames` 将自动向上取整为 2 的幂）
pub fn create_audio_ring(
    target_frames: usize,
    frame_bytes: usize,
) -> (AudioRingProducer, AudioRingConsumer) {
    let capacity_frames = target_frames.max(1024).next_power_of_two();
    let total_bytes = capacity_frames.saturating_mul(frame_bytes.max(1));
    let mut vec = Vec::with_capacity(total_bytes);
    for _ in 0..total_bytes {
        vec.push(UnsafeCell::new(0u8));
    }

    let inner = Arc::new(AudioRingInner {
        buf: vec.into_boxed_slice(),
        capacity_frames,
        mask: capacity_frames - 1,
        frame_bytes: frame_bytes.max(1),
        write_frame: AtomicU64::new(0),
        read_frame: AtomicU64::new(0),
    });

    (
        AudioRingProducer {
            inner: Arc::clone(&inner),
        },
        AudioRingConsumer { inner },
    )
}

impl AudioRingProducer {
    #[inline]
    pub fn frame_bytes(&self) -> usize {
        self.inner.frame_bytes
    }

    #[inline]
    pub fn capacity_frames(&self) -> usize {
        self.inner.capacity_frames
    }

    #[inline]
    pub fn written_frames(&self) -> u64 {
        self.inner.write_frame.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn available_read(&self) -> usize {
        let w = self.inner.write_frame.load(Ordering::Relaxed);
        let r = self.inner.read_frame.load(Ordering::Acquire);
        w.saturating_sub(r).min(self.inner.capacity_frames as u64) as usize
    }

    #[inline]
    pub fn available_write(&self) -> usize {
        let w = self.inner.write_frame.load(Ordering::Relaxed);
        let r = self.inner.read_frame.load(Ordering::Acquire);
        let used = w.saturating_sub(r) as usize;
        self.inner.capacity_frames.saturating_sub(used)
    }

    /// 写入打包好的交错字节切片，返回实际写入的完整帧数
    pub fn push_raw_frames(&mut self, src: &[u8]) -> usize {
        let fb = self.inner.frame_bytes;
        let input_frames = src.len() / fb;
        if input_frames == 0 {
            return 0;
        }

        let w = self.inner.write_frame.load(Ordering::Relaxed);
        let r = self.inner.read_frame.load(Ordering::Acquire);
        let used = w.saturating_sub(r) as usize;
        let free = self.inner.capacity_frames.saturating_sub(used);
        let to_write = input_frames.min(free);
        if to_write == 0 {
            return 0;
        }

        let start_idx = (w as usize) & self.inner.mask;
        let first_frames = to_write.min(self.inner.capacity_frames - start_idx);
        let second_frames = to_write - first_frames;

        unsafe {
            let base_ptr = self.inner.buf.as_ptr() as *mut u8;
            std::ptr::copy_nonoverlapping(
                src.as_ptr(),
                base_ptr.add(start_idx * fb),
                first_frames * fb,
            );
            if second_frames > 0 {
                std::ptr::copy_nonoverlapping(
                    src.as_ptr().add(first_frames * fb),
                    base_ptr,
                    second_frames * fb,
                );
            }
        }

        self.inner
            .write_frame
            .store(w + to_write as u64, Ordering::Release);
        to_write
    }
}

impl AudioRingConsumer {
    #[inline]
    pub fn frame_bytes(&self) -> usize {
        self.inner.frame_bytes
    }

    #[inline]
    pub fn capacity_frames(&self) -> usize {
        self.inner.capacity_frames
    }

    #[inline]
    pub fn read_frames_total(&self) -> u64 {
        self.inner.read_frame.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn available_read(&self) -> usize {
        let w = self.inner.write_frame.load(Ordering::Acquire);
        let r = self.inner.read_frame.load(Ordering::Relaxed);
        w.saturating_sub(r).min(self.inner.capacity_frames as u64) as usize
    }

    /// 零分配直接拷贝至 WASAPI DMA 目标指针（或复用临时缓冲区），返回实际读取的帧数
    ///
    /// # Safety
    /// 调用方必须确保 `dst` 至少可连续写入 `max_frames * self.frame_bytes()` 字节。
    pub unsafe fn pop_into_raw(&mut self, dst: *mut u8, max_frames: usize) -> usize {
        if max_frames == 0 || dst.is_null() {
            return 0;
        }
        let fb = self.inner.frame_bytes;
        let w = self.inner.write_frame.load(Ordering::Acquire);
        let r = self.inner.read_frame.load(Ordering::Relaxed);
        let avail = w.saturating_sub(r) as usize;
        let to_read = max_frames.min(avail);
        if to_read == 0 {
            return 0;
        }

        let start_idx = (r as usize) & self.inner.mask;
        let first_frames = to_read.min(self.inner.capacity_frames - start_idx);
        let second_frames = to_read - first_frames;

        let base_ptr = self.inner.buf.as_ptr() as *const u8;
        std::ptr::copy_nonoverlapping(base_ptr.add(start_idx * fb), dst, first_frames * fb);
        if second_frames > 0 {
            std::ptr::copy_nonoverlapping(
                base_ptr,
                dst.add(first_frames * fb),
                second_frames * fb,
            );
        }

        self.inner
            .read_frame
            .store(r + to_read as u64, Ordering::Release);
        to_read
    }

    /// 仅由消费者在确认生产者暂停的 Seek/清空屏障中调用，丢弃全部未消费帧
    pub fn discard_all(&mut self) -> u64 {
        let w = self.inner.write_frame.load(Ordering::Acquire);
        let r = self.inner.read_frame.load(Ordering::Relaxed);
        let dropped = w.saturating_sub(r);
        self.inner.read_frame.store(w, Ordering::Release);
        dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn test_spsc_ring_wraparound_bit_exact() {
        let frame_bytes = 8usize;
        let (mut prod, mut cons) = create_audio_ring(1024, frame_bytes);
        assert_eq!(prod.capacity_frames(), 1024);

        // 先写 700 帧并消费 700 帧，让读/写游标停在接近回绕末尾处
        let mut init_data = vec![0u8; 700 * frame_bytes];
        for (i, chunk) in init_data.chunks_exact_mut(frame_bytes).enumerate() {
            chunk.copy_from_slice(&(i as u64).to_le_bytes());
        }
        assert_eq!(prod.push_raw_frames(&init_data), 700);
        let mut init_out = vec![0u8; 700 * frame_bytes];
        let got_init = unsafe { cons.pop_into_raw(init_out.as_mut_ptr(), 700) };
        assert_eq!(got_init, 700);
        assert_eq!(init_out, init_data);

        // 再连续分批跨 1024 边界写入 900 帧，全部逐字节核对
        let mut pattern = vec![0u8; 900 * frame_bytes];
        for (i, chunk) in pattern.chunks_exact_mut(frame_bytes).enumerate() {
            chunk.copy_from_slice(&((0xDEAD_0000_0000_0000u64) + i as u64).to_le_bytes());
        }
        assert_eq!(prod.push_raw_frames(&pattern[..500 * frame_bytes]), 500);
        assert_eq!(prod.push_raw_frames(&pattern[500 * frame_bytes..]), 400);
        assert_eq!(cons.available_read(), 900);

        let mut out = vec![0u8; 900 * frame_bytes];
        let got1 = unsafe { cons.pop_into_raw(out.as_mut_ptr(), 450) };
        let got2 = unsafe { cons.pop_into_raw(out.as_mut_ptr().add(450 * frame_bytes), 450) };
        assert_eq!(got1 + got2, 900);
        assert_eq!(out, pattern);
        assert_eq!(cons.available_read(), 0);
    }

    #[test]
    fn test_spsc_ring_multithread_high_rate_96k_integrity() {
        // 模拟 96kHz / 2ch / 32-bit 连续 5 秒高吞吐（480,000 帧），跨越数十次环形回绕
        let frame_bytes = 8usize;
        let total_frames = 480_000u64;
        let (mut prod, mut cons) = create_audio_ring(16_384, frame_bytes);

        let producer_handle = thread::spawn(move || {
            let mut sent = 0u64;
            let mut batch = vec![0u8; 1024 * frame_bytes];
            while sent < total_frames {
                let n = (total_frames - sent).min(1024) as usize;
                for i in 0..n {
                    let seq = sent + i as u64;
                    let l = (seq.wrapping_mul(2654435761) & 0xFFFF_FFFF) as u32;
                    let r = (!l).wrapping_add(17);
                    let off = i * frame_bytes;
                    batch[off..off + 4].copy_from_slice(&l.to_le_bytes());
                    batch[off + 4..off + 8].copy_from_slice(&r.to_le_bytes());
                }
                let mut offset = 0usize;
                while offset < n {
                    let wrote = prod.push_raw_frames(&batch[offset * frame_bytes..n * frame_bytes]);
                    if wrote == 0 {
                        thread::yield_now();
                    } else {
                        offset += wrote;
                    }
                }
                sent += n as u64;
            }
        });

        let consumer_handle = thread::spawn(move || {
            let mut recv = 0u64;
            let mut out = vec![0u8; 768 * frame_bytes];
            while recv < total_frames {
                let want = (total_frames - recv).min(768) as usize;
                let got = unsafe { cons.pop_into_raw(out.as_mut_ptr(), want) };
                if got == 0 {
                    thread::yield_now();
                    continue;
                }
                for i in 0..got {
                    let seq = recv + i as u64;
                    let expected_l = (seq.wrapping_mul(2654435761) & 0xFFFF_FFFF) as u32;
                    let expected_r = (!expected_l).wrapping_add(17);
                    let off = i * frame_bytes;
                    let actual_l = u32::from_le_bytes(out[off..off + 4].try_into().unwrap());
                    let actual_r = u32::from_le_bytes(out[off + 4..off + 8].try_into().unwrap());
                    assert_eq!(actual_l, expected_l, "帧 {seq} 左声道错字节");
                    assert_eq!(actual_r, expected_r, "帧 {seq} 右声道错字节");
                }
                recv += got as u64;
            }
        });

        producer_handle.join().expect("生产者线程异常");
        consumer_handle.join().expect("消费者线程异常");
    }
}
