# UTF-8 scalar and transfer checks

Use a fresh output directory with the Slime 0.0.8 CLI, Node, Clang and Python 3.10+.

```fish
node bench/v008/conformance/text.mjs target/release/slime target/text-probes
python3 -B bench/v008/conformance/text_audit.py target/text-probes
```

Four generated sources clear an existing owned string, append a prefix, try a
runtime Unicode scalar, append a suffix, and transfer ownership through a
function. Prefixes alternate between composed and decomposed é. Suffixes
exercise empty text, an emoji sequence, Hindi and a longer multibyte string.
A moved-value mutation of each source must produce E0407 at the old owner.

Each export takes 16 inputs, including NUL, UTF-8 width boundaries, both
ends of the surrogate range and out-of-range values. The result packs
acceptance and byte equality flags, byte length and the four-byte padded
slice between prefix and suffix. For invalid inputs the append must fail
and leave the surrounding string unchanged. Equality distinguishes the
two spellings of é without normalizing them.

The Python audit independently encodes the scalars, reconstructs the generated
sources and C driver, checks diagnostic byte spans and compares all 256
observations from VM, JIT, a native C consumer and Wasm. The long-suffix fixture also runs every integer from 0 through
0x110000 inclusive through both the native and Wasm exports. That covers
every Unicode scalar, every surrogate and the first out-of-range value.
At byte offset eight times the input, `text_3/native.bin` and
`text_3/wasm.bin` retain the eight-byte result in big-endian order.
The verifier checks each file's length and digest and independently
compares all 2,228,226 additional results with Python UTF-8 encoding.
VM and JIT coverage remains the original 16 inputs per source.
This checks scalar insertion, not grapheme segmentation.
