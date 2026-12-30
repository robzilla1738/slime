# Freestanding WebAssembly scalar math

The C sources, *_data.h files and COPYRIGHT come unmodified from musl 1.2.5
(src/math and the root license). Source archive at
https://deb.debian.org/debian/pool/main/m/musl/musl_1.2.5.orig.tar.gz
with SHA-256 a9a118bbe84d8764da0ea0d28b3ab3fae8477fc7e4085d90102b8596fc7c75e4.

The local headers supply the small subset of musl's internal environment needed
for clang's freestanding wasm32 target. WebAssembly rounds to nearest and has
no observable floating-point status flags. The driver compiles the functions and precisions referenced by the IR.
Power and exponential share lookup tables. Sine, cosine and tangent include large-argument
range reduction. The emitted module carries the MIT notice and, when the
trigonometry sources are used, the applicable Sun notices in a custom section.
