# `model_import` — SafeTensors, GGUF v2/v3 & ONNX Protobuf Model Importers

Pure Slime (`edition = "2026"`, zero `unsafe`, zero implicit capabilities) bounds-checked binary model parsers and family schema validators:

- `src/safetensors.slime`: strict SafeTensors parser checking header size bounds, dtypes (`F64`/`F32`/`F16`/`BF16`/`I32`/`I8`/`U8`), checked shape byte-length products, truncation, and pairwise non-overlapping `data_offsets`.
- `src/gguf.slime`: strict GGUF v2/v3 parser validating magic, version, metadata KV skipping (all scalar/string/array value types), tensor descriptors, and 32-byte payload alignment.
- `src/onnx_lite.slime`: minimal bounds-checked ONNX protobuf wire parser extracting IR version, graph name, node count, and initializer tensor names/shapes/dtypes.
- `src/families.slime`: schema validators for three open model families — **Llama** (SafeTensors), **GPT-2** (GGUF v2/v3), and **ViT** (ONNX protobuf).
