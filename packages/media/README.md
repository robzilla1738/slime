# `media` — Safe, Memory-Bounded Media Decoders, Encoders, Shaping & GPU Kernels

Pure Slime (`edition = "2026"`, zero `unsafe`/`trusted` code, zero capabilities) package delivering bounded media decoding, encoding, SVG rasterization, OpenType text shaping, audio/video container demuxing, and `@cpu_gpu` pointwise color-space/compositing kernels.

Every entry point enforces caller-supplied `MediaLimits` (input bytes, output bytes, width/height/pixels, compression ratio, chunk/box/frame/sample counts, nesting depth, SVG elements/segments, font glyph count) with checked `u64`/`usize` arithmetic before allocating buffers. Note: `MediaLimits.strict_default()` sets `max_compression_ratio = 100`; callers that want to decode highly compressible solid-color PNGs (above 100x) may set `max_compression_ratio = 0` (which relies on the exact `IHDR`-derived output byte cap and `max_output_bytes`).

## Format Coverage

| Format | Module | Status |
| --- | --- | --- |
| PNG | `media.png` | Full RFC 2083 decoder (color types 0/2/3/4/6, depths 1/2/4/8/16, `PLTE`/`tRNS`/`gAMA`/`sRGB`, all 5 filters, Adam7 interlacing, strict CRC-32 & chunk order) + lossless RGBA8 encoder |
| JPEG | `media.jpeg` | Baseline sequential (`SOF0`) & extended sequential (`SOF1`) decoder (8/16-bit DQT, DHT, DRI/RST0–7, byte stuffing, grayscale/YCbCr/Adobe RGB/CMYK, arbitrary sampling up to 4x4, fast separable 8x8 IDCT). Progressive (`SOF2`) returns `UnsupportedFeature`. |
| WebP | `media.webp` | Full RIFF/WEBP container parser (`VP8X`/`ALPH`/`ANIM`/`ANMF`/`VP8 `/`VP8L`) + full RFC 9649 `VP8L` lossless pixel decoder (Predictor, Cross-color, SubtractGreen, ColorIndexing, meta-Huffman, color cache, LZ77 + 2D distance map). Lossy `VP8 ` & animation return `UnsupportedCodec`/`UnsupportedFeature`. |
| AVIF | `media.avif` | ISOBMFF/HEIF container parser (`ftyp`, `meta`, `pitm`, `iloc` v0/v1/v2, `idat`, `iprp`/`ipco`/`ispe`/`av1C`/`auxC`) + AV1 OBU parser (LEB128 sizing, sequence header detection). AV1 pixel synthesis returns `UnsupportedCodec`. |
| SVG | `media.svg` | Safe parser via `std.xml` (rejects `<!DOCTYPE>`/`<!ENTITY>` billion laughs, `<script>`, `<foreignObject>`, external `href`) + scanline rasterizer (`viewBox`, `<g transform>`, `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon`, `path` `M/m/L/l/H/h/V/v/C/c/S/s/Q/q/T/t/Z/z`, `nonzero`/`evenodd`, fill/stroke, opacity, Porter-Duff source-over). |
| OpenType | `media.opentype` | sfnt directory & table validation (`head`, `maxp`, `hhea`, `hmtx`, `cmap` formats 0/4/6/12, `loca` short/long, `glyf` simple + bounded-depth compound, `kern` format 0, `GSUB`/`GPOS` presence) + `shape_text` glyph positioning. |
| WAV | `media.wav` | Full RIFF/WAVE decoder (PCM 8/16/24/32, IEEE float 32/64 with NaN/Inf sanitization, `WAVE_FORMAT_EXTENSIBLE` GUID check, odd-size chunk padding) + PCM16 encoder. |
| FLAC | `media.flac` | Full RFC 9639 decoder (`STREAMINFO` + metadata blocks, UTF-8 coded frame/sample number, CRC-8 frame header, CRC-16 frame footer, `CONSTANT`/`VERBATIM`/`FIXED`/`LPC` subframes with `i64` accumulators, Rice/Rice2 partitions, left/right/mid-side stereo decorrelation). |
| MP3 | `media.mp3` | ID3v2/ID3v1 skipper, MPEG-1/2/2.5 Layer I/II/III frame header validator, Xing/Info header reader, Layer III side-info bounds check. Full Huffman/IMDCT/polyphase synthesis returns `UnsupportedCodec`. |
| Opus (Ogg) | `media.opus` | Ogg page parser with strict Ogg CRC-32 verification, `OpusHead` & `OpusTags` parsing, RFC 6716 TOC & frame-packing validation (codes 0/1/2/3, padding bounds). SILK/CELT waveform synthesis returns `UnsupportedCodec`. |
| Video containers | `media.video` | Bounded demuxers/probers for MP4/ISOBMFF (`ftyp`/`moov`/`mvhd`/`trak`/`tkhd`/`hdlr`/`stsd`/`stsz`/`moof`/`traf`), WebM/Matroska (EBML VINT, `Segment`/`Info`/`Tracks`/`Cluster`), and AVI/RIFF (`avih`/`hdrl`). H.264/HEVC/VP8/VP9/AV1 frame decompression is not implemented. |
| GPU kernels | `media.gpu` | `@cpu_gpu` pointwise kernels (`ycbcr_bt601_to_rgba`, `ycbcr_bt709_to_rgba`, `ycbcr_bt2020_to_rgba`, `jpeg_ycbcr_to_rgba`, `srgb_rgba_to_linear`, `linear_rgba_to_srgb`, `premultiply_rgba`, `composite_over_rgba`) verified via `--gpu-oracle` and compiled to WGSL/MSL/HLSL/SPIR-V/Wasm32. |
