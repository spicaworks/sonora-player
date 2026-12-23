#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""生成免版权的 Sonora 24-bit / 96 kHz 立体声试音文件（纯 Python 标准库）。

输出内容位于 sample_test_tracks/generated_demo/（已被 .gitignore 忽略）：
- Sonora_Demo_24bit_96kHz.wav：3 秒柔和 Cmaj7 和弦（含首尾淡入淡出防爆音）
- Sonora_Demo_24bit_96kHz.cue：标准 UTF-8 CUE 分轨描述文件
- Sonora_Demo_24bit_96kHz.lrc：双语时间轴测试歌词
"""

from __future__ import annotations

import math
import struct
import sys
import wave
from pathlib import Path

SAMPLE_RATE = 96_000
CHANNELS = 2
SAMPLE_WIDTH = 3  # 24-bit PCM
DURATION_SEC = 3.0
MAX_INT24 = (1 << 23) - 1

ROOT = Path(__file__).resolve().parent.parent
OUT_DIR = ROOT / "sample_test_tracks" / "generated_demo"
STEM = "Sonora_Demo_24bit_96kHz"


def pack_int24_le(sample: float) -> bytes:
    """将 [-1.0, 1.0] 浮点样本饱和量化为小端 24-bit 有符号 PCM 字节。"""
    clamped = max(-1.0, min(1.0, sample))
    val = int(round(clamped * MAX_INT24))
    return struct.pack("<i", val)[:3]


def generate_wav(wav_path: Path) -> None:
    """合成 3 秒柔和 Cmaj7 立体声和弦并写入 24-bit / 96 kHz WAV。"""
    total_frames = int(SAMPLE_RATE * DURATION_SEC)
    fade_frames = int(SAMPLE_RATE * 0.25)
    # 温暖的大七和弦频率（C4 / E4 / G4 / B4）
    freqs_l = (261.63, 329.63, 392.00)
    freqs_r = (261.63, 392.00, 493.88)

    raw_frames = bytearray(total_frames * CHANNELS * SAMPLE_WIDTH)
    offset = 0
    for n in range(total_frames):
        t = n / SAMPLE_RATE
        # 余弦平滑淡入淡出，避免起止瞬间直流跳变爆音
        if n < fade_frames:
            env = 0.5 * (1.0 - math.cos(math.pi * n / fade_frames))
        elif n > total_frames - fade_frames:
            rem = max(0, total_frames - n)
            env = 0.5 * (1.0 - math.cos(math.pi * rem / fade_frames))
        else:
            env = 1.0

        sig_l = sum(math.sin(2.0 * math.pi * f * t) for f in freqs_l) / len(freqs_l)
        sig_r = sum(math.sin(2.0 * math.pi * f * t) for f in freqs_r) / len(freqs_r)
        gain = 0.42 * env

        raw_frames[offset : offset + 3] = pack_int24_le(sig_l * gain)
        raw_frames[offset + 3 : offset + 6] = pack_int24_le(sig_r * gain)
        offset += 6

    with wave.open(str(wav_path), "wb") as wf:
        wf.setnchannels(CHANNELS)
        wf.setsampwidth(SAMPLE_WIDTH)
        wf.setframerate(SAMPLE_RATE)
        wf.writeframes(raw_frames)


def generate_cue(cue_path: Path) -> None:
    """写出配套的 UTF-8 CUE 分轨文件。"""
    cue_text = (
        'PERFORMER "Sonora Reference Lab"\n'
        'TITLE "Cmaj7 Demo Master (24-bit/96kHz)"\n'
        f'FILE "{STEM}.wav" WAVE\n'
        "  TRACK 01 AUDIO\n"
        '    TITLE "Amber Prelude (Cmaj7)"\n'
        '    PERFORMER "Sonora Reference Lab"\n'
        "    INDEX 01 00:00:00\n"
    )
    cue_path.write_text(cue_text, encoding="utf-8")


def generate_lrc(lrc_path: Path) -> None:
    """写出配套的双语时间轴 LRC 测试歌词。"""
    lrc_text = (
        "[ti:Amber Prelude (Cmaj7)]\n"
        "[ar:Sonora Reference Lab]\n"
        "[al:Cmaj7 Demo Master (24-bit/96kHz)]\n"
        "[00:00.00]Sonora 24-bit / 96 kHz Bit-Perfect Reference\n"
        "[00:00.00]Sonora 24-bit / 96 kHz 纯音直通参考试音\n"
        "[00:01.50]Warm Cmaj7 Harmonic Envelope\n"
        "[00:01.50]柔和 Cmaj7 立体声谐波包络\n"
    )
    lrc_path.write_text(lrc_text, encoding="utf-8")


def main() -> int:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    wav_path = OUT_DIR / f"{STEM}.wav"
    cue_path = OUT_DIR / f"{STEM}.cue"
    lrc_path = OUT_DIR / f"{STEM}.lrc"

    generate_wav(wav_path)
    generate_cue(cue_path)
    generate_lrc(lrc_path)

    print(f"PASS: 已生成免版权试音包 -> {OUT_DIR}")
    for fp in (wav_path, cue_path, lrc_path):
        print(f"  - {fp.name} ({fp.stat().st_size} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
