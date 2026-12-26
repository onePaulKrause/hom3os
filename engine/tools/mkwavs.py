#!/usr/bin/env python3
"""Makes the sound files of the AUDIO check (fixtures/audio/*.wav): short RIFF/WAVE files in
every sample kind the engine reads, at several rates, each a fixed mix of two tones and noise.
Chromium's decoding of each (tools/mkaudiofixtures.js) is what the engine's is held to.
    python3 -I tools/mkwavs.py fixtures/audio
Files that are already there are left as they are."""
import math
import os
import struct
import sys


def signal(frames, rate, seed, channels):
    """One list of floats per channel, within -0.8..0.8: two tones and a fixed noise."""
    out = []
    for c in range(channels):
        s = (seed + c * 977) & 0xFFFFFFFF
        ch = []
        for i in range(frames):
            s = (s * 1664525 + 1013904223) & 0xFFFFFFFF
            n = s / 2147483648.0 - 1.0
            t = i / rate
            v = 0.45 * math.sin(2 * math.pi * (310.0 + 90.0 * c) * t) + 0.2 * math.sin(2 * math.pi * 2750.0 * t + c) + 0.15 * n
            ch.append(v)
        out.append(ch)
    return out


def mulaw(v):
    """G.711 mu-law: a 16-bit sample to a byte."""
    sign = 0x80 if v >= 0 else 0
    m = min(abs(v), 32635) + 0x84
    seg = 7
    mask = 0x4000
    while seg > 0 and not (m & mask):
        seg -= 1
        mask >>= 1
    return (~(sign | (seg << 4) | ((m >> (seg + 3)) & 0x0F))) & 0xFF


def alaw(v):
    """G.711 A-law: a 16-bit sample to a byte."""
    sign = 0x80 if v >= 0 else 0
    m = min(abs(v), 32767) >> 3
    if m < 32:
        seg, low = 0, m >> 1
    else:
        seg = 1
        while seg < 7 and m >= (64 << (seg - 1)):
            seg += 1
        low = (m >> seg) & 0x0F
    return (sign | (seg << 4) | low) ^ 0x55


def pack(kind, chans):
    """Interleaved bytes of one sample kind; returns (format tag, bits, bytes)."""
    frames = len(chans[0])
    b = bytearray()
    for i in range(frames):
        for ch in chans:
            v = ch[i]
            if kind == "u8":
                b.append(max(0, min(255, int(round(v * 127.0)) + 128)))
            elif kind == "s16":
                b += struct.pack("<h", int(round(v * 32767.0)))
            elif kind == "s24":
                b += struct.pack("<i", int(round(v * 8388607.0)))[:3]
            elif kind == "s32":
                b += struct.pack("<i", int(round(v * 2147483647.0)))
            elif kind == "f32":
                b += struct.pack("<f", v)
            elif kind == "ulaw":
                b.append(mulaw(int(round(v * 32767.0))))
            elif kind == "alaw":
                b.append(alaw(int(round(v * 32767.0))))
    tag, bits = {"u8": (1, 8), "s16": (1, 16), "s24": (1, 24), "s32": (1, 32), "f32": (3, 32), "ulaw": (7, 8), "alaw": (6, 8)}[kind]
    return tag, bits, bytes(b)


def wav(kind, rate, chans, extensible=False, extra=b""):
    tag, bits, data = pack(kind, chans)
    n = len(chans)
    block = n * bits // 8
    if extensible:
        guid = struct.pack("<H", tag) + bytes.fromhex("000000001000800000aa00389b71")
        fmt = struct.pack("<HHIIHHHHI", 0xFFFE, n, rate, rate * block, block, bits, 22, bits, 0) + guid
    elif tag != 1:
        fmt = struct.pack("<HHIIHHH", tag, n, rate, rate * block, block, bits, 0)
    else:
        fmt = struct.pack("<HHIIHH", tag, n, rate, rate * block, block, bits)
    body = b"WAVE" + b"fmt " + struct.pack("<I", len(fmt)) + fmt + extra
    if tag != 1 and not extensible:
        body += b"fact" + struct.pack("<II", 4, len(chans[0]))
    body += b"data" + struct.pack("<I", len(data)) + data + (b"\0" if len(data) & 1 else b"")
    return b"RIFF" + struct.pack("<I", len(body)) + body


# name: (sample kind, rate, channels, frames, seed, extensible header, a chunk before the sound)
FILES = {
    "w48k16s.wav": ("s16", 48000, 2, 2400, 11, False, b""),
    "w44k16s.wav": ("s16", 44100, 2, 2205, 12, False, b""),
    "w22k8m.wav": ("u8", 22050, 1, 1102, 13, False, b""),
    "w44k24m.wav": ("s24", 44100, 1, 2205, 14, True, b""),
    "w48k32m.wav": ("s32", 48000, 1, 1200, 15, False, b""),
    "w32kf32s.wav": ("f32", 32000, 2, 1600, 16, False, b""),
    "w8kulaw.wav": ("ulaw", 8000, 1, 400, 17, False, b""),
    "w8kalaw.wav": ("alaw", 8000, 1, 400, 18, False, b""),
    "w96k16m.wav": ("s16", 96000, 1, 4800, 19, False, b""),
    "w11k16m.wav": ("s16", 11025, 1, 551, 20, False, b""),
    # a chunk of odd length before the sound (its pad byte must be stepped over)
    "w44k16m_list.wav": ("s16", 44100, 1, 1103, 21, False, b"LIST" + struct.pack("<I", 13) + b"INFOINAM\x01\x00\x00\x00x" + b"\0"),
}


def main():
    if len(sys.argv) != 2:
        print("usage: mkwavs.py <folder>")
        return 2
    made = 0
    for name, (kind, rate, n, frames, seed, ext, extra) in sorted(FILES.items()):
        path = os.path.join(sys.argv[1], name)
        if os.path.exists(path):
            continue
        with open(path, "xb") as f:
            f.write(wav(kind, rate, signal(frames, rate, seed, n), ext, extra))
        made += 1
    print("WAVS: %d made, %d there already" % (made, len(FILES) - made))
    return 0


if __name__ == "__main__":
    sys.exit(main())
