# `ml` — Replayable Model Training, Attention, Quantization & Tokenizer

Pure Slime (`edition = "2026"`, zero `unsafe`, zero implicit capabilities) package built on [`packages/tensor`](../tensor):

- `src/layers.slime`: shape-checked `Linear`, `Conv2d`, `LayerNorm`, `Embedding`, and stable `softmax_cross_entropy` with forward and reverse-mode backward passes verified against central finite differences.
- `src/attention.slime`: shape-checked `MultiHeadAttention` (optional causal mask) with forward and backward passes.
- `src/optim.slime`: deterministic `SgdState`, `AdamWState`, and `clip_grad_norm`.
- `src/quant.slime`: symmetric per-row `QuantInt8` and GGUF-compatible 32-weight `QuantQ4Block` quantization, dequantization, direct dot/matvec, and `measure_quant_error`.
- `src/tokenizer.slime`: deterministic byte-level `BpeTokenizer` (`train`, `encode`, `decode` with exact UTF-8 byte round-trip).
- `src/hash.slime`: pure FIPS-180-4 SHA-256 and exact IEEE-754 binary32 LE encoder (`sha256_f32_le`).
- `src/train.slime`: replayable end-to-end training loops (`train_image_cnn`, `train_text_model`) producing identical `weights_sha256` digests for identical `(seed, data, config)`.
- `src/error.slime`: tolerance-gated `select_chip_route` (selects Apple Neural Engine / Metal / external GPU only when available and within stated probe tolerance; fails closed on forced refusal).
- `src/gpu_infer.slime`: `@cpu_gpu` inference kernels compiling to a `< 1 MB` web/Wasm build before weights (`7,780–8,057 B` raw / `5,076–5,117 B` gzip).
- Standalone cross-chip harness (`docs/v0.1.0/evidence/orders/M03/bench/`): C++20 strict deterministic runner and live Apple M5 Max Metal 4 GPU trainer with SHA-256 comparison (`verify_m03.py`), kept outside the package root so `packages/ml` stays 100% pure Slime with zero native inputs.
