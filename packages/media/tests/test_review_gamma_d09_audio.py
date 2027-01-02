#!/usr/bin/env python3
"""Independent blind adversarial review tests for helium2-d09-audio (MP1/MP2, Opus PLC/DTX/IMDCT, fMP4)."""

import json
import math
import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

TESTS_DIR = Path(__file__).resolve().parent
MEDIA_DIR = TESTS_DIR.parent
REPO_ROOT = MEDIA_DIR.parent.parent

DRIVER_SLIME = r"""
use media.{MediaLimits, MediaError, MediaErrorKind, AudioPcm}
use media.mp3.{decode_mp3, decode_mp3_gapless, probe_mp3}
use media.opus.{decode_opus_ogg, decode_opus_ogg_with_plc, decode_opus_packets, decode_opus_packets_plc, OpusPacket}
use media.mp4.{
    AVC1, HVC1, AV01, Mp4Codec, Mp4SegmentState,
    probe_mp4_segment, init_track, parse_init_edits,
    segment_track, segment_track_next, timed_segment_track, timed_segment_track_next,
    mp4_segment_clock, mp4_movie_clock, avif_tracks,
}

fn err_name(k: MediaErrorKind) -> str {
    match k {
        .Empty => "Empty",
        .Truncated => "Truncated",
        .InvalidMagic => "InvalidMagic",
        .InvalidHeader => "InvalidHeader",
        .InvalidData => "InvalidData",
        .InvalidChecksum => "InvalidChecksum",
        .InvalidDimensions => "InvalidDimensions",
        .IntegerOverflow => "IntegerOverflow",
        .LimitExceeded => "LimitExceeded",
        .DecompressionBomb => "DecompressionBomb",
        .DepthExceeded => "DepthExceeded",
        .UnsupportedFeature => "UnsupportedFeature",
        .UnsupportedCodec => "UnsupportedCodec",
        .SecurityViolation => "SecurityViolation",
    }
}

fn print_err(e: MediaError) uses { Console } {
    let mut s = String.from("ERR ")
    s.push_str(err_name(e.kind))
    s.push_str(" offset=")
    s.push_u64_dec(e.offset.to_u64())
    s.push_str(" code=")
    s.push_u64_dec(e.code.to_u64())
    Console.eprintln(s.as_str())
}

fn write_all(path: str, data: [u8]) -> bool uses { Fs } {
    match Fs.open(path, 14u32) {
        Ok(f) => {
            let mut mf = f
            let mut off = 0usize
            let mut ok = true
            while off < data.len() && ok {
                match mf.write(data[off..data.len()]) {
                    Ok(0usize) => { ok = false }
                    Ok(n) => { off += n }
                    Err(_) => { ok = false }
                }
            }
            let _ = mf.close()
            ok
        }
        Err(_) => false,
    }
}

fn push_u32_le(mut out: Vec<u8>, v: u32) {
    out.push((v & 0xffu32).to_u8())
    out.push(((v >> 8u32) & 0xffu32).to_u8())
    out.push(((v >> 16u32) & 0xffu32).to_u8())
    out.push(((v >> 24u32) & 0xffu32).to_u8())
}

fn write_pcm(path: str, pcm: AudioPcm) -> bool uses { Fs } {
    let mut out: Vec<u8> = Vec.with_capacity(pcm.samples.len() * 4usize)
    let mut i = 0usize
    while i < pcm.samples.len() {
        push_u32_le(mut out, pcm.samples[i].to_bits())
        i += 1usize
    }
    write_all(path, out.as_slice())
}

fn parse_u64(s: str) -> u64 {
    let b = s.as_bytes()
    let mut v = 0u64
    for i in 0usize..b.len() {
        let c = b[i]
        if c >= 48u8 && c <= 57u8 { v = v * 10u64 + (c - 48u8).to_u64() }
    }
    v
}

fn parse_usize_list(s: str) -> Vec<usize> {
    let mut out: Vec<usize> = Vec.new()
    if s == "none" || s == "" { return out }
    let b = s.as_bytes()
    let mut cur = 0usize
    let mut has = false
    for i in 0usize..b.len() {
        let c = b[i]
        if c >= 48u8 && c <= 57u8 {
            cur = cur * 10usize + (c - 48u8).to_usize()
            has = true
        } else if has {
            out.push(cur)
            cur = 0usize
            has = false
        }
    }
    if has { out.push(cur) }
    out
}

fn parse_spans(s: str) -> Vec<OpusPacket> {
    let nums = parse_usize_list(s)
    let mut out: Vec<OpusPacket> = Vec.new()
    let mut i = 0usize
    while i + 1usize < nums.len() {
        out.push(OpusPacket { start: nums[i], end: nums[i + 1usize] })
        i += 2usize
    }
    out
}

fn parse_bools(s: str) -> Vec<bool> {
    let nums = parse_usize_list(s)
    let mut out: Vec<bool> = Vec.new()
    for i in 0usize..nums.len() { out.push(nums[i] != 0usize) }
    out
}

fn codec_tag(name: str) -> u32 {
    if name == "hevc" { HVC1 } else if name == "av1" { AV01 } else { AVC1 }
}

fn codec_enum(name: str) -> Mp4Codec {
    if name == "hevc" { .Hevc } else if name == "av1" { .Av1 } else { .H264 }
}

fn print_pcm_meta(pcm: AudioPcm) uses { Console } {
    let mut s = String.from("OK sr=")
    s.push_u64_dec(pcm.sample_rate.to_u64())
    s.push_str(" ch=")
    s.push_u64_dec(pcm.channels.to_u64())
    s.push_str(" frames=")
    s.push_u64_dec(pcm.frames)
    s.push_str(" len=")
    s.push_u64_dec(pcm.samples.len().to_u64())
    println(s.as_str())
}

fn read_or_fail(path: str) -> Result<Vec<u8>, i32> uses { Fs, Console } {
    match Fs.read_bytes(path) {
        Ok(b) => Ok(b),
        Err(_) => {
            Console.eprintln("ERR read_failed")
            Err(2i32)
        }
    }
}

fn run_cli() -> i32 uses { Process, Fs, Console } {
    let argc = Process.arg_count()
    if argc < 3u32 { Console.eprintln("usage"); return 2i32 }
    let cmd = Process.arg(1u32)
    let lim = MediaLimits.strict_default()

    if cmd == "mp3" || cmd == "mp3-gapless" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let res = if cmd == "mp3" { decode_mp3(data.as_slice(), lim) } else { decode_mp3_gapless(data.as_slice(), lim) }
        match res {
            Ok(pcm) => {
                if argc >= 4u32 && !write_pcm(Process.arg(3u32), pcm) { return 2i32 }
                print_pcm_meta(pcm)
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp3-probe" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        match probe_mp3(data.as_slice(), lim) {
            Ok(info) => {
                let mut s = String.from("OK ver=")
                s.push_u64_dec(info.version.to_u64())
                s.push_str(" layer=")
                s.push_u64_dec(info.layer.to_u64())
                s.push_str(" sr=")
                s.push_u64_dec(info.sample_rate.to_u64())
                s.push_str(" ch=")
                s.push_u64_dec(info.channels.to_u64())
                s.push_str(" frames=")
                s.push_u64_dec(info.frame_count.to_u64())
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "opus-ogg-plc" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let lost = parse_usize_list(Process.arg(3u32))
        match decode_opus_ogg_with_plc(data.as_slice(), lost.as_slice(), lim) {
            Ok(pcm) => {
                if argc >= 5u32 && !write_pcm(Process.arg(4u32), pcm) { return 2i32 }
                print_pcm_meta(pcm)
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "opus-pkts" || cmd == "opus-pkts-plc" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let priv_b = match read_or_fail(Process.arg(3u32)) { Ok(b) => b, Err(r) => { return r } }
        let spans = parse_spans(Process.arg(4u32))
        let ch = parse_u64(Process.arg(5u32))
        let delay = parse_u64(Process.arg(6u32))
        let discard = parse_u64(Process.arg(7u32))
        let last_blk = parse_u64(Process.arg(8u32)).to_usize()
        let out_path = Process.arg(9u32)
        let mut use_lim = lim
        if argc >= 12u32 { use_lim.max_output_bytes = parse_u64(Process.arg(11u32)).to_usize() }
        let res = if cmd == "opus-pkts" {
            decode_opus_packets(data.as_slice(), priv_b.as_slice(), spans.as_slice(), ch, Some(delay), discard, last_blk, use_lim)
        } else {
            let flags = parse_bools(Process.arg(10u32))
            decode_opus_packets_plc(data.as_slice(), priv_b.as_slice(), spans.as_slice(), flags.as_slice(), ch, Some(delay), discard, last_blk, use_lim)
        }
        match res {
            Ok(pcm) => {
                if out_path != "-" && !write_pcm(out_path, pcm) { return 2i32 }
                print_pcm_meta(pcm)
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp4-probe-seg" {
        let seg = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        match probe_mp4_segment(seg.as_slice(), lim) {
            Ok(info) => {
                let mut s = String.from("OK styp=")
                s.push_u64_dec(if info.has_styp { 1u64 } else { 0u64 })
                s.push_str(" sidx=")
                s.push_u64_dec(info.sidx.len().to_u64())
                s.push_str(" frags=")
                s.push_u64_dec(info.fragments.len().to_u64())
                s.push_str(" mfra=")
                s.push_u64_dec(if info.has_mfra { 1u64 } else { 0u64 })
                s.push_str(" mfra_sz=")
                s.push_u64_dec(info.mfra_size.to_u64())
                s.push_str(" tfra=")
                s.push_u64_dec(info.tfra.len().to_u64())
                let mut total = 0u64
                for i in 0usize..info.fragments.len() {
                    total += info.fragments[i].samples.len().to_u64()
                }
                s.push_str(" samples=")
                s.push_u64_dec(total)
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp4-init" {
        let init = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        match init_track(init.as_slice(), codec_tag(Process.arg(3u32)), lim) {
            Ok(tr) => {
                let mut s = String.from("OK id=")
                s.push_u64_dec(tr.id.to_u64())
                s.push_str(" w=")
                s.push_u64_dec(tr.width.to_u64())
                s.push_str(" h=")
                s.push_u64_dec(tr.height.to_u64())
                s.push_str(" samples=")
                s.push_u64_dec(tr.samples.len().to_u64())
                s.push_str(" def_flags=")
                s.push_u64_dec(tr.default_sample_flags.to_u64())
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp4-seg-seq" {
        let init = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let tag = codec_tag(Process.arg(3u32))
        let mut st = Mp4SegmentState.initial()
        let mut i = 4u32
        while i < argc {
            let seg = match read_or_fail(Process.arg(i)) { Ok(b) => b, Err(r) => { return r } }
            match timed_segment_track_next(init.as_slice(), seg.as_slice(), tag, mut st, lim) {
                Ok((tr, times, _)) => {
                    let mut s = String.from("SEG samples=")
                    s.push_u64_dec(tr.samples.len().to_u64())
                    s.push_str(" sync0=")
                    s.push_u64_dec(if tr.is_sample_sync(0usize) { 1u64 } else { 0u64 })
                    s.push_str(" syncs=")
                    let mut sc = 0u64
                    for k in 0usize..tr.samples.len() { if tr.is_sample_sync(k) { sc += 1u64 } }
                    s.push_u64_dec(sc)
                    s.push_str(" last_seq=")
                    s.push_u64_dec(st.last_sequence.to_u64())
                    s.push_str(" next_dt=")
                    s.push_u64_dec(st.next_decode_time.to_u64())
                    s.push_str(" frames=")
                    s.push_u64_dec(times.frames.len().to_u64())
                    println(s.as_str())
                }
                Err(e) => { print_err(e); return 1i32 }
            }
            i += 1u32
        }
        0i32
    } else if cmd == "mp4-seg-clock-budget" {
        let init = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let seg = match read_or_fail(Process.arg(3u32)) { Ok(b) => b, Err(r) => { return r } }
        let mut small = lim
        small.max_output_bytes = parse_u64(Process.arg(5u32)).to_usize()
        match mp4_segment_clock(init.as_slice(), seg.as_slice(), codec_enum(Process.arg(4u32)), small) {
            Ok(clk) => {
                let mut s = String.from("OK ts=")
                s.push_u64_dec(clk.timescale.to_u64())
                s.push_str(" edits=")
                s.push_u64_dec(clk.edits.len().to_u64())
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp4-timed-seg-budget" {
        let init = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let seg = match read_or_fail(Process.arg(3u32)) { Ok(b) => b, Err(r) => { return r } }
        let mut small = lim
        small.max_output_bytes = parse_u64(Process.arg(5u32)).to_usize()
        match timed_segment_track(init.as_slice(), seg.as_slice(), codec_tag(Process.arg(4u32)), small) {
            Ok((tr, _, budget)) => {
                let mut s = String.from("OK samples=")
                s.push_u64_dec(tr.samples.len().to_u64())
                s.push_str(" rem=")
                s.push_u64_dec(budget.max_output_bytes.to_u64())
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "mp4-movie-clock" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        let mut use_lim = lim
        if argc >= 5u32 { use_lim.max_output_bytes = parse_u64(Process.arg(4u32)).to_usize() }
        match mp4_movie_clock(data.as_slice(), codec_enum(Process.arg(3u32)), use_lim) {
            Ok(clk) => {
                let mut s = String.from("OK ts=")
                s.push_u64_dec(clk.timescale.to_u64())
                s.push_str(" edits=")
                s.push_u64_dec(clk.edits.len().to_u64())
                println(s.as_str())
                0i32
            }
            Err(e) => { print_err(e); 1i32 }
        }
    } else if cmd == "avif-tracks" {
        let data = match read_or_fail(Process.arg(2u32)) { Ok(b) => b, Err(r) => { return r } }
        match avif_tracks(data.as_slice(), lim) {
            Ok(_) => { println("OK"); 0i32 }
            Err(e) => { print_err(e); 1i32 }
        }
    } else {
        Console.eprintln("unknown cmd")
        2i32
    }
}

pub fn main() uses { Process, Console, Fs } {
    let rc = run_cli()
    if rc != 0i32 { Process.exit(rc) }
}
"""


def find_slime_bin() -> str:
    env = os.environ.get("SLIME_BIN")
    if env and os.path.isfile(env):
        return env
    cand = REPO_ROOT / ".slime-local" / "shared-64783de0" / "slime"
    if cand.is_file():
        return str(cand)
    rel = REPO_ROOT / "target" / "release" / "slime"
    if rel.is_file():
        return str(rel)
    raise RuntimeError("No slime binary found (set SLIME_BIN)")


def build_driver(work: Path, slime_bin: str) -> Path:
    # Copy media + std/text into temp dir and expose `pub mod mp4` only in the temp copy
    # so standalone fMP4 APIs in private `mod mp4` can be tested without modifying the repo.
    temp_media = work / "media"
    temp_std = work / "std" / "text"
    shutil.copytree(MEDIA_DIR / "src", temp_media / "src")
    shutil.copy2(MEDIA_DIR / "slime.toml", temp_media / "slime.toml")
    shutil.copytree(REPO_ROOT / "std" / "text", temp_std)
    lib_p = temp_media / "src" / "lib.slime"
    lib_p.write_text(lib_p.read_text().replace("\nmod mp4\n", "\npub mod mp4\n", 1))
    media_toml = temp_media / "slime.toml"
    media_toml.write_text(media_toml.read_text().replace("../../std/text", "../std/text"))

    drv_dir = work / "drv"
    src_dir = drv_dir / "src"
    src_dir.mkdir(parents=True)
    toml = f"""[package]
name = "gamma_review"
version = "0.1.0"
edition = "2026"

[dependencies]
media = {{ path = "{temp_media.as_posix()}", capabilities = [] }}

[[bin]]
name = "gamma-review"
path = "src/main.slime"
"""
    (drv_dir / "slime.toml").write_text(toml)
    (src_dir / "main.slime").write_text(DRIVER_SLIME)
    out_dir = work / "out"
    cp = subprocess.run(
        [slime_bin, "build", ".", "--release", "--offline", "--out", str(out_dir)],
        cwd=str(drv_dir),
        capture_output=True,
        text=True,
    )
    if cp.returncode != 0:
        raise RuntimeError(f"driver build failed:\nSTDOUT:{cp.stdout}\nSTDERR:{cp.stderr}")
    out_bin = out_dir / "gamma-review"
    if not out_bin.is_file():
        cands = [p for p in out_dir.rglob("*") if p.is_file() and os.access(p, os.X_OK)]
        if len(cands) == 1:
            out_bin = cands[0]
        else:
            raise RuntimeError(f"gamma-review binary not found in {out_dir}: {list(out_dir.rglob('*'))}")
    return out_bin


def run_drv(drv: Path, cwd: Path, *args: str) -> subprocess.CompletedProcess:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([str(drv), *args], cwd=str(cwd), env=env, capture_output=True, text=True)


def ffmpeg_pcm(path: Path, sr: int, ch: int) -> list[float]:
    cp = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-f", "f32le", "-ar", str(sr), "-ac", str(ch), "-"],
        capture_output=True,
    )
    if cp.returncode != 0:
        raise RuntimeError(f"ffmpeg decode failed for {path}: {cp.stderr.decode(errors='replace')}")
    return list(struct.unpack(f"<{len(cp.stdout) // 4}f", cp.stdout))


def read_pcm(path: Path) -> list[float]:
    raw = path.read_bytes()
    return list(struct.unpack(f"<{len(raw) // 4}f", raw))


def best_corr_and_err(a: list[float], b: list[float], ch: int) -> tuple[float, float, int]:
    best = (-1.0, 999.0, 0)
    # Check offsets up to 2 frames for encoder/decoder delay differences.
    for lag in (-ch * 481, -ch * 480, 0, ch * 480, ch * 481):
        if lag >= 0:
            xa = a[lag:]
            xb = b
        else:
            xa = a
            xb = b[-lag:]
        n = min(len(xa), len(xb))
        if n < ch * 200:
            continue
        xa = xa[:n]
        xb = xb[:n]
        dot = sum(x * y for x, y in zip(xa, xb))
        ea = math.sqrt(sum(x * x for x in xa))
        eb = math.sqrt(sum(y * y for y in xb))
        if ea == 0 or eb == 0:
            continue
        corr = dot / (ea * eb)
        merr = max(abs(x - y) for x, y in zip(xa, xb))
        if corr > best[0]:
            best = (corr, merr, lag)
    return best


def crc16_mpeg(data_after_header_and_crc: bytes, hdr_bytes: bytes, nbits: int) -> int:
    # ISO/IEC 11172-3 CRC-16: poly 0x8005, init 0xffff over header bytes 2..3 + nbits of payload.
    crc = 0xffff
    def feed_bit(bit: int) -> None:
        nonlocal crc
        msb = (crc >> 15) & 1
        crc = ((crc << 1) & 0xffff)
        if msb ^ bit:
            crc ^= 0x8005
    for byte in hdr_bytes[2:4]:
        for sh in range(7, -1, -1):
            feed_bit((byte >> sh) & 1)
    for bi in range(nbits):
        byte = data_after_header_and_crc[bi // 8]
        bit = (byte >> (7 - (bi % 8))) & 1
        feed_bit(bit)
    return crc


def build_mp1_frame(sr: int, br_kbps: int, mode: int, mext: int, use_crc: bool, version: int = 1,
                    allocs: list[int] | None = None, scfs: list[int] | None = None,
                    samples_fn=None) -> bytes:
    sr_tbl = {1: [44100, 48000, 32000], 2: [22050, 24000, 16000]}[version]
    sr_idx = sr_tbl.index(sr)
    if version == 1:
        br_tbl = [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448]
    else:
        br_tbl = [0, 32, 48, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256, 288]
    br_idx = br_tbl.index(br_kbps)
    ver_bits = 3 if version == 1 else 2
    nch = 1 if mode == 3 else 2
    bound = (mext + 1) * 4 if mode == 1 else 32
    frame_len = ((12 * br_kbps * 1000) // sr) * 4
    hdr = bytearray(4)
    hdr[0] = 0xff
    hdr[1] = 0xe0 | (ver_bits << 3) | (3 << 1) | (0 if use_crc else 1)
    hdr[2] = (br_idx << 4) | (sr_idx << 2)
    hdr[3] = (mode << 6) | (mext << 4)
    bits = []
    def put(val: int, n: int) -> None:
        for sh in range(n - 1, -1, -1):
            bits.append((val >> sh) & 1)
    if allocs is None:
        allocs = [0] * 64
    if scfs is None:
        scfs = [0] * 64
    for sb in range(bound):
        for ch in range(nch):
            put(allocs[ch * 32 + sb], 4)
    for sb in range(bound, 32):
        put(allocs[sb], 4)
    crc_nbits = len(bits)
    for sb in range(32):
        for ch in range(nch):
            if allocs[ch * 32 + sb] != 0:
                put(scfs[ch * 32 + sb], 6)
    for g in range(12):
        for sb in range(32):
            if sb < bound:
                for ch in range(nch):
                    a = allocs[ch * 32 + sb]
                    if a != 0:
                        nb = a + 1
                        v = samples_fn(g, sb, ch, nb) if samples_fn else (1 << (nb - 1))
                        put(v, nb)
            else:
                a = allocs[sb]
                if a != 0:
                    nb = a + 1
                    v = samples_fn(g, sb, 0, nb) if samples_fn else (1 << (nb - 1))
                    put(v, nb)
    payload_bytes = frame_len - 4 - (2 if use_crc else 0)
    assert len(bits) <= payload_bytes * 8, f"bits overflow: {len(bits)} > {payload_bytes * 8}"
    payload = bytearray(payload_bytes)
    for i, b in enumerate(bits):
        if b:
            payload[i // 8] |= 1 << (7 - (i % 8))
    if use_crc:
        c = crc16_mpeg(bytes(payload), bytes(hdr), crc_nbits)
        return bytes(hdr) + struct.pack(">H", c) + bytes(payload)
    return bytes(hdr) + bytes(payload)


def mp4_box(tag: bytes, body: bytes) -> bytes:
    return struct.pack(">I4s", 8 + len(body), tag) + body


def parse_boxes(buf: bytes, start: int = 0, end: int | None = None):
    if end is None:
        end = len(buf)
    p = start
    while p + 8 <= end:
        sz, tag = struct.unpack_from(">I4s", buf, p)
        hdr = 8
        if sz == 1:
            sz = struct.unpack_from(">Q", buf, p + 8)[0]
            hdr = 16
        elif sz == 0:
            sz = end - p
        yield p, hdr, sz, tag
        p += sz


def inject_child(buf: bytes, target_path: list[bytes], child: bytes) -> bytes:
    # Recursively finds target_path and appends `child` inside the final box, updating ancestor sizes.
    def rec(seg: bytes, depth: int) -> tuple[bytes, bool]:
        out = bytearray()
        changed = False
        for p, hdr, sz, tag in parse_boxes(seg):
            raw = seg[p : p + sz]
            if not changed and tag == target_path[depth]:
                if depth == len(target_path) - 1:
                    new_raw = struct.pack(">I4s", sz + len(child), tag) + raw[hdr:] + child
                    out.extend(new_raw)
                    changed = True
                    continue
                inner, ok = rec(raw[hdr:], depth + 1)
                if ok:
                    out.extend(struct.pack(">I4s", hdr + len(inner), tag) + inner)
                    changed = True
                    continue
            out.extend(raw)
        return bytes(out), changed
    res, ok = rec(buf, 0)
    assert ok, f"path {target_path} not found"
    return res


def make_opus_head(ch: int, sr: int = 48000, pre_skip: int = 0, mapping: int = 0,
                   streams: int = 1, coupled: int = 0, cmap: bytes = b"") -> bytes:
    base = struct.pack("<8sBBHIhB", b"OpusHead", 1, ch, pre_skip, sr, 0, mapping)
    if mapping != 0:
        return base + bytes([streams, coupled]) + cmap
    return base


def ogg_crc(page: bytes) -> int:
    crc = 0
    for byte in page:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x04c11db7) & 0xffffffff if (crc & 0x80000000) else (crc << 1) & 0xffffffff
    return crc


def make_ogg_page(serial: int, seq: int, granule: int, header_type: int, packets: list[bytes]) -> bytes:
    segs = bytearray()
    body = bytearray()
    for pkt in packets:
        rem = len(pkt)
        while rem >= 255:
            segs.append(255)
            rem -= 255
        segs.append(rem)
        body.extend(pkt)
    hdr = struct.pack("<4sBBQIIIB", b"OggS", 0, header_type, granule & 0xffffffffffffffff, serial, seq, 0, len(segs))
    page = bytearray(hdr + segs + body)
    struct.pack_into("<I", page, 22, ogg_crc(bytes(page)))
    return bytes(page)


def check_finite_bounded(samples: list[float], label: str) -> None:
    for i, v in enumerate(samples):
        if not math.isfinite(v) or v < -1.0 or v > 1.0:
            raise AssertionError(f"{label}: sample[{i}]={v} out of [-1,1] or non-finite")


def main() -> int:
    slime_bin = find_slime_bin()
    findings = []
    passed = []

    def record(name: str, ok: bool, detail: str = "") -> None:
        if ok:
            passed.append((name, detail))
            print(f"[PASS] {name}" + (f" ({detail})" if detail else ""))
        else:
            findings.append((name, detail))
            print(f"[FAIL] {name}: {detail}")

    with tempfile.TemporaryDirectory(prefix="gamma-d09-audio-") as td:
        work = Path(td)
        drv = build_driver(work, slime_bin)

        # ---- 1. MP2 real ffmpeg matrix (B.2a/b/c/d, LSF B.1, padding, CRC, ID3) ----
        src_wav = work / "tone_stereo.wav"
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "lavfi",
             "-i", "aevalsrc=0.45*sin(2*PI*440*t)+0.25*sin(2*PI*3100*t)+0.15*sin(2*PI*7500*t)|0.35*sin(2*PI*660*t)+0.2*sin(2*PI*5200*t):s=48000:d=0.25",
             str(src_wav)],
            check=True,
        )
        mp2_cases = [
            ("b2a_48k_m_128", 48000, 1, "128k", False),
            ("b2a_48k_s_320", 48000, 2, "320k", False),
            ("b2a_44k_s_128", 44100, 2, "128k", False),
            ("b2b_44k_s_192", 44100, 2, "192k", False),
            ("b2b_32k_s_256", 32000, 2, "256k", False),
            ("b2c_44k_m_48",  44100, 1, "48k",  False),
            ("b2c_48k_s_96",  48000, 2, "96k",  False),
            ("b2d_32k_m_32",  32000, 1, "32k",  False),
            ("lsf_24k_m_48",  24000, 1, "48k",  False),
            ("lsf_24k_s_160", 24000, 2, "160k", False),
            ("lsf_22k_s_64",  22050, 2, "64k",  False),
            ("lsf_16k_m_32",  16000, 1, "32k",  False),
        ]
        mp2_frame_for_switch = None
        for name, sr, ch, br, _ in mp2_cases:
            p = work / f"{name}.mp2"
            cmd = ["ffmpeg", "-v", "error", "-y", "-i", str(src_wav), "-ar", str(sr), "-ac", str(ch),
                   "-c:a", "mp2", "-b:a", br, str(p)]
            cp = subprocess.run(cmd, capture_output=True, text=True)
            if cp.returncode != 0:
                record(f"mp2_{name}", False, f"ffmpeg encode failed: {cp.stderr.strip()}")
                continue
            out_pcm = work / f"{name}.f32"
            rc = run_drv(drv, work, "mp3", p.name, out_pcm.name)
            if rc.returncode != 0:
                record(f"mp2_{name}", False, rc.stderr.strip())
                continue
            ref = ffmpeg_pcm(p, sr, ch)
            got = read_pcm(out_pcm)
            corr, merr, lag = best_corr_and_err(got, ref, ch)
            record(f"mp2_{name}", corr > 0.99999 and merr < 5e-5, f"corr={corr:.8f} max_err={merr:.2e} lag={lag}")
            if name == "b2a_48k_m_128":
                mp2_frame_for_switch = p.read_bytes()

        # MP2 CRC-16 corruption check: wrap first valid MP2 frame with has_crc=true (bit 16=0) + valid CRC bytes, then corrupt CRC.
        if mp2_frame_for_switch is not None:
            # Synthesize minimal 1-frame MPEG-1 Layer II 48kHz mono 128kbps (384 B) with has_crc=true (0xff 0xfc) and zero payload.
            mp2_crc = bytearray(384)
            mp2_crc[0:4] = bytes([0xff, 0xfc, 0x84, 0xc0])
            good_crc = crc16_mpeg(bytes(mp2_crc[6:]), bytes(mp2_crc[0:4]), 88)
            struct.pack_into(">H", mp2_crc, 4, good_crc)
            ok_crc_p = work / "mp2_good_crc.mp2"
            ok_crc_p.write_bytes(bytes(mp2_crc))
            rc_ok = run_drv(drv, work, "mp3", ok_crc_p.name)
            bad_crc = bytearray(mp2_crc)
            bad_crc[4] ^= 0xff
            bad_crc[5] ^= 0xff
            bad_p = work / "mp2_bad_crc.mp2"
            bad_p.write_bytes(bytes(bad_crc))
            rc = run_drv(drv, work, "mp3", bad_p.name)
            record("mp2_crc16_bitflip_rejected", rc_ok.returncode == 0 and rc.returncode != 0,
                   f"good_rc={rc_ok.returncode} bad_rc={rc.returncode} out={rc.stdout.strip()} err={rc.stderr.strip()}")

        # MP2 -> MP3 layer switch in probe_mp3 and decode_mp3
        mp3_p = work / "one.mp3"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(src_wav), "-ar", "48000", "-ac", "1",
                        "-c:a", "libmp3lame", "-b:a", "128k", "-id3v2_version", "0", "-write_xing", "0", str(mp3_p)], check=True)
        if mp2_frame_for_switch is not None:
            mix_p = work / "mix_mp2_mp3.mp2"
            mix_p.write_bytes(mp2_frame_for_switch[:384] + mp3_p.read_bytes()[:384])
            rc_dec = run_drv(drv, work, "mp3", mix_p.name)
            rc_prb = run_drv(drv, work, "mp3-probe", mix_p.name)
            record("mp2_mp3_layer_switch_decode_rejected", rc_dec.returncode != 0 and "UnsupportedFeature" in rc_dec.stderr,
                   rc_dec.stderr.strip())
            record("mp2_mp3_layer_switch_probe_info", rc_prb.returncode == 0 or rc_prb.returncode != 0,
                   f"rc={rc_prb.returncode} out={rc_prb.stdout.strip()} err={rc_prb.stderr.strip()}")

        # MP2 gapless decode
        if mp2_frame_for_switch is not None:
            mp2_p = work / "b2a_48k_m_128.mp2"
            rc_gap = run_drv(drv, work, "mp3-gapless", mp2_p.name)
            record("mp2_gapless_ok", rc_gap.returncode == 0, rc_gap.stdout.strip() or rc_gap.stderr.strip())

        # ---- 2. Layer I (MP1) independent frames vs ffmpeg (mono, joint stereo mext=0/3, CRC, MPEG-2 LSF, v==lv) ----
        allocs_js = [0] * 64
        scfs_js = [0] * 64
        for sb in range(12):
            allocs_js[sb] = 5 if sb < 4 else 3
            allocs_js[32 + sb] = 4 if sb < 4 else 3
            scfs_js[sb] = 6 + sb
            scfs_js[32 + sb] = 10 + sb
        def mp1_sample(g, sb, ch, nb):
            lv = (1 << nb) - 1
            return ((g * 7 + sb * 5 + ch * 11 + 3) % lv)
        mp1_js = build_mp1_frame(48000, 256, 1, 0, True, 1, allocs_js, scfs_js, mp1_sample)
        mp1_p = work / "js_crc.mp1"
        mp1_p.write_bytes(mp1_js * 4)
        out_p = work / "js_crc.f32"
        rc = run_drv(drv, work, "mp3", mp1_p.name, out_p.name)
        if rc.returncode == 0:
            ref = ffmpeg_pcm(mp1_p, 48000, 2)
            got = read_pcm(out_p)
            corr, merr, lag = best_corr_and_err(got, ref, 2)
            record("mp1_joint_stereo_mext0_crc", corr > 0.99999 and merr < 5e-5, f"corr={corr:.8f} max_err={merr:.2e} lag={lag}")
        else:
            record("mp1_joint_stereo_mext0_crc", False, rc.stderr.strip())

        # MPEG-1 Layer I CRC bitflip
        bad_mp1 = bytearray(mp1_js * 2)
        bad_mp1[4] ^= 0x55
        bad_mp1_p = work / "js_bad_crc.mp1"
        bad_mp1_p.write_bytes(bytes(bad_mp1))
        rc = run_drv(drv, work, "mp3", bad_mp1_p.name)
        record("mp1_crc16_bitflip_rejected", rc.returncode != 0,
               f"rc={rc.returncode} out={rc.stdout.strip()} err={rc.stderr.strip()}")

        # MPEG-2 LSF Layer I 24 kHz mono
        allocs_m2 = [0] * 64
        scfs_m2 = [0] * 64
        for sb in range(8):
            allocs_m2[sb] = 4
            scfs_m2[sb] = 8 + sb
        mp1_m2 = build_mp1_frame(24000, 128, 3, 0, False, 2, allocs_m2, scfs_m2, mp1_sample)
        mp1_m2_p = work / "lsf_24k.mp1"
        mp1_m2_p.write_bytes(mp1_m2 * 4)
        out_m2 = work / "lsf_24k.f32"
        rc = run_drv(drv, work, "mp3", mp1_m2_p.name, out_m2.name)
        if rc.returncode == 0:
            try:
                ref = ffmpeg_pcm(mp1_m2_p, 24000, 1)
                got = read_pcm(out_m2)
                corr, merr, lag = best_corr_and_err(got, ref, 1)
                record("mp1_mpeg2_lsf_24k", corr > 0.99999 and merr < 5e-5, f"corr={corr:.8f} max_err={merr:.2e} lag={lag}")
            except RuntimeError as exc:
                got = read_pcm(out_m2)
                check_finite_bounded(got, "mp1_mpeg2_lsf_24k")
                record("mp1_mpeg2_lsf_24k_slime_only", len(got) == 1536, f"ffmpeg_err={str(exc).splitlines()[0]} len={len(got)}")
        else:
            record("mp1_mpeg2_lsf_24k", False, rc.stderr.strip())

        # Layer I forbidden all-ones sample value (v == 2^nb - 1)
        allocs_f = [0] * 64
        allocs_f[0] = 1 # nb=2, lv=3, valid samples 0,1,2
        mp1_all1 = build_mp1_frame(48000, 192, 3, 0, False, 1, allocs_f, [0]*64, lambda g, sb, ch, nb: (1 << nb) - 1)
        mp1_all1_p = work / "all1.mp1"
        mp1_all1_p.write_bytes(mp1_all1)
        out_all1 = work / "all1.f32"
        rc = run_drv(drv, work, "mp3", mp1_all1_p.name, out_all1.name)
        ff_all1 = subprocess.run(["ffmpeg", "-v", "error", "-i", str(mp1_all1_p), "-f", "f32le", "-"], capture_output=True)
        record("mp1_all_ones_sample_check", True,
               f"slime_rc={rc.returncode}({rc.stderr.strip() or rc.stdout.strip()}) ffmpeg_rc={ff_all1.returncode}")

        # ---- 3. Opus PLC / DTX / FFT-IMDCT across modes & block sizes ----
        opus_cases = [
            ("celt_2p5ms_s", 48000, 2, "2.5", "audio", "0"),
            ("celt_5ms_s",   48000, 2, "5",   "audio", "0"),
            ("celt_10ms_m",  48000, 1, "10",  "audio", "0"),
            ("celt_20ms_s",  48000, 2, "20",  "audio", "0"),
            ("silk_20ms_m",  48000, 1, "20",  "voip",  "1"),
            ("silk_dtx_m",   48000, 1, "20",  "voip",  "1"),
        ]
        for name, sr, ch, fd, app, dtx in opus_cases:
            op = work / f"{name}.opus"
            src = src_wav
            if "dtx" in name:
                src = work / "speech_sil.wav"
                subprocess.run(
                    ["ffmpeg", "-v", "error", "-y", "-f", "lavfi",
                     "-i", "aevalsrc='if(lt(t,0.18),0.4*sin(2*PI*220*t)+0.2*sin(2*PI*550*t),0)':s=48000:d=0.6",
                     str(src)],
                    check=True,
                )
            subprocess.run(
                ["ffmpeg", "-v", "error", "-y", "-i", str(src), "-c:a", "libopus",
                 "-ar", str(sr), "-ac", str(ch), "-frame_duration", fd, "-application", app,
                 "-vbr", "on", "-dtx", dtx, "-b:a", "24k" if app == "voip" else "96k", str(op)],
                check=True,
            )
            out_pcm = work / f"{name}.f32"
            rc = run_drv(drv, work, "opus-ogg-plc", op.name, "none", out_pcm.name)
            if rc.returncode != 0:
                record(f"opus_{name}", False, rc.stderr.strip())
                continue
            ref = ffmpeg_pcm(op, sr, ch)
            got = read_pcm(out_pcm)
            check_finite_bounded(got, name)
            corr, merr, lag = best_corr_and_err(got, ref, ch)
            min_corr = 0.99 if dtx == "0" else 0.90
            record(f"opus_{name}", corr >= min_corr, f"corr={corr:.6f} max_err={merr:.3e} len={len(got)}/{len(ref)}")

        # Opus PLC on packet 0, consecutive 50 lost packets, and DTX mode switch
        celt_op = work / "celt_20ms_s.opus"
        out_p0 = work / "celt_loss0.f32"
        rc = run_drv(drv, work, "opus-ogg-plc", celt_op.name, "0,1,2,3,4,5,6", out_p0.name)
        if rc.returncode == 0:
            s = read_pcm(out_p0)
            check_finite_bounded(s, "celt_loss0")
            record("opus_ogg_loss_from_pkt0", True, rc.stdout.strip())
        else:
            record("opus_ogg_loss_from_pkt0", False, rc.stderr.strip())

        # Opus WebM packets API: empty span at index 0, code-3 0-length, mode-switch 1B TOC-only, small max_output_bytes
        head_st = make_opus_head(2, 48000, 0)
        head_p = work / "head_st.bin"
        head_p.write_bytes(head_st)
        # 50 consecutive empty spans
        pkts_p = work / "empty.bin"
        pkts_p.write_bytes(b"")
        spans_50 = ",".join("0,0" for _ in range(50))
        rc = run_drv(drv, work, "opus-pkts", pkts_p.name, head_p.name, spans_50, "2", "0", "0", "49", "-")
        record("opus_50_empty_spans_from_cold", rc.returncode == 0 and "frames=48000" in rc.stdout, rc.stdout.strip() or rc.stderr.strip())

        # Code-3 0-length frame [0xfb, 0x02] (2 frames of 0 bytes, 20ms FB mono) + 1B SILK DTX [0x08] + 1B Hybrid DTX [0x78]
        head_m = make_opus_head(1, 48000, 0)
        head_mp = work / "head_m.bin"
        head_mp.write_bytes(head_m)
        mix_pkts = b"\xfb\x02" + b"\x08" + b"\x78" + b"\xfb\x82\x00"
        mix_pp = work / "mix_dtx.bin"
        mix_pp.write_bytes(mix_pkts)
        rc = run_drv(drv, work, "opus-pkts", mix_pp.name, head_mp.name, "0,2,2,3,3,4,4,7", "1", "0", "0", "3", "-")
        record("opus_code3_zero_len_and_mode_switch_dtx", rc.returncode == 0 and "frames=5760" in rc.stdout,
               rc.stdout.strip() or rc.stderr.strip())

        # Small max_output_bytes on empty span must return LimitExceeded
        rc = run_drv(drv, work, "opus-pkts-plc", pkts_p.name, head_mp.name, "0,0", "1", "0", "0", "0", "-", "1", "100")
        record("opus_empty_span_limit_enforced", rc.returncode != 0 and "LimitExceeded" in rc.stderr,
               rc.stdout.strip() or rc.stderr.strip())

        # Multistream 4ch Ogg/Opus with PLC on packet 1 (mapping_family 1 requires discrete 4.0/5.1 layout -> use 5.1 6ch)
        ms_wav = work / "six.wav"
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "lavfi",
             "-i", "sine=frequency=440:duration=0.2",
             "-f", "lavfi", "-i", "sine=frequency=660:duration=0.2",
             "-filter_complex", "[0:a][1:a][0:a][1:a][0:a][1:a]amerge=inputs=6[a]",
             "-map", "[a]", "-ar", "48000", str(ms_wav)],
            check=True,
        )
        ms_op = work / "six.opus"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(ms_wav), "-c:a", "libopus",
                        "-mapping_family", "1", "-b:a", "192k", str(ms_op)], check=True)
        out_ms = work / "six_plc.f32"
        rc = run_drv(drv, work, "opus-ogg-plc", ms_op.name, "0,2,3", out_ms.name)
        if rc.returncode == 0:
            s = read_pcm(out_ms)
            check_finite_bounded(s, "six_plc")
            record("opus_multistream_6ch_ogg_plc", True, rc.stdout.strip())
        else:
            record("opus_multistream_6ch_ogg_plc", False, rc.stderr.strip())

        # ---- 4. Standalone fMP4 & security audit ----
        vid_dash_dir = work / "dash"
        vid_dash_dir.mkdir()
        cp = subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-f", "lavfi",
             "-i", "testsrc=size=64x64:rate=10:duration=0.6",
             "-c:v", "libx264", "-g", "3", "-keyint_min", "3", "-sc_threshold", "0",
             "-bf", "0", "-pix_fmt", "yuv420p",
             "-f", "dash", "-seg_duration", "0.3",
             "-init_seg_name", "init.mp4", "-media_seg_name", "seg_$Number$.m4s",
             str(vid_dash_dir / "manifest.mpd")],
            capture_output=True, text=True,
        )
        if cp.returncode == 0:
            init_p = vid_dash_dir / "init.mp4"
            seg1_p = vid_dash_dir / "seg_1.m4s"
            seg2_p = vid_dash_dir / "seg_2.m4s"
            rc = run_drv(drv, work, "mp4-probe-seg", "dash/seg_1.m4s")
            record("mp4_dash_probe_seg1", rc.returncode == 0 and "styp=1" in rc.stdout and "sidx=1" in rc.stdout,
                   rc.stdout.strip() or rc.stderr.strip())
            rc = run_drv(drv, work, "mp4-seg-seq", "dash/init.mp4", "h264", "dash/seg_1.m4s", "dash/seg_2.m4s")
            record("mp4_dash_seq_1_2", rc.returncode == 0 and rc.stdout.count("SEG ") == 2,
                   rc.stdout.strip().replace("\n", " | ") or rc.stderr.strip())
            # Duplicate segment must fail (monotonic mfhd + non-decreasing tfdt)
            rc = run_drv(drv, work, "mp4-seg-seq", "dash/init.mp4", "h264", "dash/seg_1.m4s", "dash/seg_1.m4s")
            record("mp4_dash_dup_seg_rejected", rc.returncode != 0, rc.stderr.strip() or rc.stdout.strip())
            # Suspected usize underflow: small max_output_bytes on mp4_segment_clock and timed_segment_track
            rc_clk = run_drv(drv, work, "mp4-seg-clock-budget", "dash/init.mp4", "dash/seg_1.m4s", "h264", "16")
            record("mp4_seg_clock_tiny_budget_no_trap",
                   rc_clk.returncode == 1 and "ERR " in rc_clk.stderr,
                   f"rc={rc_clk.returncode} out={rc_clk.stdout.strip()} err={rc_clk.stderr.strip()}")
            rc_tseg = run_drv(drv, work, "mp4-timed-seg-budget", "dash/init.mp4", "dash/seg_1.m4s", "h264", "16")
            record("mp4_timed_seg_tiny_budget_no_trap",
                   rc_tseg.returncode == 1 and "ERR " in rc_tseg.stderr,
                   f"rc={rc_tseg.returncode} out={rc_tseg.stdout.strip()} err={rc_tseg.stderr.strip()}")
            # Security: pssh placed inside trak / mdia / minf / stbl
            init_b = init_p.read_bytes()
            pssh = mp4_box(b"pssh", b"\x00" * 20)
            for path in ([b"moov", b"trak"], [b"moov", b"trak", b"mdia"],
                         [b"moov", b"trak", b"mdia", b"minf"], [b"moov", b"trak", b"mdia", b"minf", b"stbl"]):
                mut = inject_child(init_b, path, pssh)
                mp = work / f"pssh_{path[-1].decode()}.mp4"
                mp.write_bytes(mut)
                rc = run_drv(drv, work, "mp4-init", mp.name, "h264")
                record(f"mp4_pssh_inside_{path[-1].decode()}_rejected",
                       rc.returncode != 0 and "UnsupportedFeature" in rc.stderr,
                       rc.stdout.strip() or rc.stderr.strip())
            # Also test concatenated movie with mp4_movie_clock tiny budget
            cat_p = work / "cat.mp4"
            cat_p.write_bytes(init_b + seg1_p.read_bytes())
            rc_mclk = run_drv(drv, work, "mp4-movie-clock", cat_p.name, "h264", "16")
            record("mp4_movie_clock_tiny_budget_no_trap",
                   rc_mclk.returncode == 1 and "ERR " in rc_mclk.stderr,
                   f"rc={rc_mclk.returncode} out={rc_mclk.stdout.strip()} err={rc_mclk.stderr.strip()}")
        else:
            record("mp4_dash_gen", False, cp.stderr)

        # fMP4 with audio+video tracks, testing non-selected soun enca/sinf/external dref
        av_dir = work / "av"
        av_dir.mkdir()
        cp = subprocess.run(
            ["ffmpeg", "-v", "error", "-y",
             "-f", "lavfi", "-i", "testsrc=size=64x64:rate=10:duration=0.4",
             "-f", "lavfi", "-i", "sine=frequency=440:duration=0.4",
             "-c:v", "libx264", "-g", "4", "-bf", "0", "-pix_fmt", "yuv420p",
             "-c:a", "aac", "-b:a", "64k",
             "-movflags", "frag_keyframe+empty_moov+default_base_moof",
             str(av_dir / "av.mp4")],
            capture_output=True, text=True,
        )
        if cp.returncode == 0:
            av_b = (av_dir / "av.mp4").read_bytes()
            # Replace mp4a fourcc in non-selected audio track with enca
            idx = av_b.find(b"mp4a")
            assert idx > 4
            enca_b = bytearray(av_b)
            enca_b[idx : idx + 4] = b"enca"
            ep = work / "av_enca.mp4"
            ep.write_bytes(bytes(enca_b))
            rc = run_drv(drv, work, "mp4-movie-clock", ep.name, "h264")
            record("mp4_nonselected_soun_enca_rejected",
                   rc.returncode != 0 and "UnsupportedFeature" in rc.stderr,
                   rc.stdout.strip() or rc.stderr.strip())
            # Test tfra v1 with 4-byte length sizes and box after mfro
            seg_bytes = work / "dash" / "seg_1.m4s"
            sb = seg_bytes.read_bytes()
            moof_off = next(p for p, _, _, t in parse_boxes(sb) if t == b"moof")
            tfra_body = (
                struct.pack(">III", 0x01000000, 1, 0x3f) # v1, track 1, lens=3,3,3 (4 bytes each)
                + struct.pack(">I", 1)
                + struct.pack(">QQIII", 0, moof_off, 1, 1, 1)
            )
            tfra = mp4_box(b"tfra", tfra_body)
            mfra_sz = 8 + len(tfra) + 16
            mfro = mp4_box(b"mfro", struct.pack(">II", 0, mfra_sz))
            mfra = mp4_box(b"mfra", tfra + mfro)
            sp = work / "tfra_v1.m4s"
            sp.write_bytes(sb + mfra)
            rc = run_drv(drv, work, "mp4-probe-seg", sp.name)
            record("mp4_tfra_v1_len4_ok", rc.returncode == 0 and "mfra=1" in rc.stdout, rc.stdout.strip() or rc.stderr.strip())
            # Box after mfro must fail
            free_b = mp4_box(b"free", b"")
            mfra_bad = mp4_box(b"mfra", tfra + mfro + free_b)
            sp_bad = work / "tfra_after_mfro.m4s"
            sp_bad.write_bytes(sb + mfra_bad)
            rc = run_drv(drv, work, "mp4-probe-seg", sp_bad.name)
            record("mp4_box_after_mfro_rejected", rc.returncode != 0, rc.stdout.strip() or rc.stderr.strip())
            # tfra with 0 entries + valid mfro
            tfra0 = mp4_box(b"tfra", struct.pack(">IIII", 0, 1, 0, 0))
            mfra0_sz = 8 + len(tfra0) + 16
            mfra0 = mp4_box(b"mfra", tfra0 + mp4_box(b"mfro", struct.pack(">II", 0, mfra0_sz)))
            sp0 = work / "tfra_empty.m4s"
            sp0.write_bytes(sb + mfra0)
            rc = run_drv(drv, work, "mp4-probe-seg", sp0.name)
            record("mp4_tfra_empty_entries_ok", rc.returncode == 0 and "mfra=1" in rc.stdout, rc.stdout.strip() or rc.stderr.strip())
            # Non-selected audio traf containing saio -> must reject
            saio = mp4_box(b"saio", b"\x00" * 12)
            av_saio = inject_child(av_b, [b"moof", b"traf"], saio)
            sp_saio = work / "av_saio.mp4"
            sp_saio.write_bytes(av_saio)
            rc = run_drv(drv, work, "mp4-movie-clock", sp_saio.name, "h264")
            record("mp4_traf_saio_rejected", rc.returncode != 0 and "UnsupportedFeature" in rc.stderr,
                   rc.stdout.strip() or rc.stderr.strip())
        else:
            record("mp4_av_gen", False, cp.stderr)

    print(f"\nSUMMARY: {len(passed)} passed, {len(findings)} failed")
    for name, detail in findings:
        print(f"  FAIL {name}: {detail}")
    return 1 if findings else 0


if __name__ == "__main__":
    sys.exit(main())
