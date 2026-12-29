# Ticket 05 live X11 measurement

The original gate failed twice for different reasons. On macOS the Linux
runner was unavailable. On Linux x86-64 at 5f85132c, with Xvfb installed,
Clang reported a missing `runtime/slime-rt-native/slime_window_x11.c`.
The SDL3 application migration in 93538c88 removed both inputs used by
this measurement. This gate measures a direct libX11 program with no
private libraries. SDL3 applications have their own checks and costs.

I tested the cause independently in a scratch directory. Using only the
two missing files from the parent of the migration, I kept the current
rasterizer, event assertions, sanitizers, build flags and script intact.

```sh
git archive 5f85132c runtime/slime-rt-c runtime/slime-rt-native tools/measure_native_ladder.sh | tar x -C "$scratch"
(cd "$scratch" && bash tools/measure_native_ladder.sh)
git archive 5c796cbbd74c886f0ba79833bca7219eca539f1c runtime/slime-rt-native/slime_window_x11.{c,h} | tar x -C "$scratch"
(cd "$scratch" && bash tools/measure_native_ladder.sh)
```

Ubuntu 24.04 x86-64 with LLVM 23.1.8 ran under Rosetta on macOS arm64.
The four stripped sizes were 14,408, 18,864, 22,952 and 27,056 bytes.
The event checks, frame hashes, memory accounting and ASan + UBSan passed.

| Local record | SHA-256 |
| --- | --- |
| Missing input | d956e0b74bab026b01bbd508f46c7f3a8fc6d6442c10236f0c34c86af0d266dc |
| Direct libX11 control | 33f8ea3cfc5bde7a3dba9ef42c9b5c3a15a36f5283b0c57e92e5e26dcec7ab9e |

The benchmark now owns the two direct libX11 inputs in
`tools/native_ladder/`. Both match the original Git blobs exactly
(`abb794848d43f1320d365922a25f4fc2455a5cdd` and
`eb06dcf67d050507d143957581afe65dacad6469`). No desktop or SDK paths
select them. Linux runs the script directly. From another host with the
project's existing local x86-64 Linux image, the same script runs in a
network-disabled container with read-only source mounts.

```sh
SLIME_X11_IMAGE=slime-v007-linux-x86_64:local bash tools/measure_native_ladder.sh
```

The resulting log matched the direct libX11 control byte for byte. The
script now also fails at the documented 1,000,000-byte ceiling.

Independent review found that the original steps ignored display presentation
errors. Each step now requires one successful presentation and the window's
recorded frame count. UBSan stops on its first undefined operation. The full
Linux four-step run passed again under Xvfb, with log SHA-256
`fe0f1ac777643e9491eebfd53caa69f3928bc3955d005c87efedbfe06ea8b719`.
