# Slime

> [!WARNING]
> **Development preview · 0.0.10**
>
> Slime can generate incorrect code. Expect breaking changes to syntax, libraries, packages and the native ABI. Use trusted code and keep production workloads and important data on established tools.

Slime is a systems programming language for small native and WebAssembly programs. Write a simulation once, test it on the CPU and run it on the GPU. Ownership and scoped views manage memory without a garbage collector.

**[Open the playground](https://robzilla1738.github.io/slime/playground.html)** · [Install a release kit](#install) · [Build from source](#try-slime-from-source) · [Language reference](docs/spec/00-overview.md)

**Building v0.1.0** · Read [AGENTS.md](AGENTS.md) and the [current handoff](docs/v0.1.0/HANDOFF.md) before claiming work. The [feature tracker](docs/v0.1.0/FEATURES.md) covers all 177 [roadmap](docs/v0.1.0/ROADMAP.md) orders. The [qualification backlog](docs/v0.1.0/QUALIFICATION-BACKLOG.md) records what still needs proof.

**New in 0.0.10** · A native task waiting for a TCP read can give its worker to another client. Keep writing ordinary functions with `tasks` and `spawn`. [Try nested tasks](docs/v0.0.10-runtime.md) or [run the TCP server with 4,095 waiting readers](bench/v010/README.md).

**Run Dispatch** ([`apps/dispatch/`](apps/dispatch/)) to search 100,003 pickup points, race for the last slot and retry a lost reply. [Replay a real reservation error](apps/dispatch/replay/) that returned the right receipt and wrote the wrong value.

With the locally built CLI on your path, create a writable example. The [prerequisites](apps/dispatch/README.md) include Node, SQLite and the native build toolchain. GPU support is optional.

```sh
slime new routing --template dispatch
cd routing
bash apps/dispatch/start.sh
```

Open [the local map](http://127.0.0.1:8790) and reserve point 7. The next search selects point 11. Cancel to restore the original result.

| [Apex Vela](apps/apex_vela/) | [Studio](apps/slime_studio/) | [Undertow](apps/fluid/) |
|:---:|:---:|:---:|
| [![Apex Vela racing game](site/art/apex.webp)](apps/apex_vela/) | [![Studio synthesizer and graphics editor](site/art/studio.webp)](apps/slime_studio/) | [![Undertow fluid simulation](site/art/undertow.webp)](apps/fluid/) |
| Race three laps with stereo sound | Play the synth and change its waveform | Record a stroke and replay it on CPU or GPU |

The **340 KiB ZIP** contains five self-contained HTML files, instructions and checksums. Extract it and open a file in Chrome. Start with **Orbit** to switch 100,003 particles between CPU and GPU, then pause and choose **Compare**. Apex Vela and Orbit’s GPU path need WebGPU. Atlas needs WebGL 2.

## One particle update on CPU and GPU

The [complete example](examples/07_cpu_gpu.slime) advances a particle under gravity. The test calls an ordinary function. For GPU execution, Slime generates a compute entry point that calls the same function for each particle and checks the final workgroup’s bounds.

```slime
@copy
struct Particle {
    pos: vec2,
    vel: vec2,
}

@cpu_gpu
fn advance(p: Particle, @uniform dt: f32) -> Particle {
    let gravity = vec2(0.0, -8.0)
    let v = p.vel + gravity * dt
    Particle { pos: p.pos + v * dt, vel: v }
}

test "particle step" {
    let p = Particle { pos: vec2(0.0, 1.0), vel: vec2(2.0, 0.0) }
    let q = advance(p, 0.25)
    assert q.pos.x == 0.5 && q.pos.y == 0.5 && q.vel.y == -2.0
}
```

For browser games, [export WebGL2 vertex and fragment shaders](docs/v0.0.8-webgl2.md) with `--emit-shaders --emit-glsl-es`. Each entry has its own file and a manifest that maps uniform names to Slime bindings. [WebAssembly host conventions](docs/v0.3-wasm-memory.md) cover slices and trap codes.

## Install

For the unpublished 0.0.10 preview, [build from this checkout](#try-slime-from-source) or [create a local toolchain archive](HANDOFF.md#0010-development-preview).

For a published version, download the tested toolchain archive for your platform (`slime-*-linux-x86_64.tar.gz` or `slime-*-macos-arm64.tar.gz`) and `SHA256SUMS` from the [GitHub releases](https://github.com/robzilla1738/slime/releases) page. Running and checking Slime programs requires **no Rust and no LLVM**.

For the full [offline SDK](tools/dist/README.md), choose the revisioned `.tar.xz` archive and use `tar -xJf slime-*.tar.xz` after verifying its checksum. Linux users need `xz-utils`. The installer and smaller toolchain use gzip.

```sh
# 1. Verify the checksum (use `shasum -a 256 -c` on macOS)
sha256sum -c --ignore-missing SHA256SUMS

# 2. Extract and put `slime` on PATH
tar -xzf slime-*.tar.gz
export PATH="$PWD/$(echo slime-*/bin):$PATH"
slime --version

# 3. Create and run a program
slime new hello
cd hello
slime run .
```

Host toolchain needs depend only on the build target:
- `slime check`, `slime test`, and `slime run` (interpreter / JIT): **no Rust, no LLVM, no C compiler needed**.
- `slime build --target native`: needs a system C compiler/linker (Xcode Command Line Tools on macOS, or `gcc`/`clang` on Linux).
- `slime build --target web`: needs Clang and `wasm-ld` (LLD).

The [archived 0.0.6 installation guide](docs/v0.0.6-release.md) applies to older binaries and offline demos.

## Try Slime from source

Use Rust 1.98 or newer with Cargo and a native linker. On macOS, Apple Clang (for example Xcode Clang 21) builds native executables and compiles Metal shaders. For WebAssembly builds (`wasm-ld`) or deterministic cross-OS release builds, install LLVM/Clang/LLD 23. See [distribution build prerequisites](tools/dist/README.md#prerequisites).

Run these commands from the repository root to build the CLI and test two examples.

```sh
cargo build --locked --release -p slime-cli
target/release/slime --version
target/release/slime test examples/01_hello_math.slime
target/release/slime test examples/07_cpu_gpu.slime
```

Expect three passing math tests and one passing particle test on the CPU. To generate the web artifacts, put Clang and `wasm-ld` on your PATH and run:

```sh
target/release/slime build examples/07_cpu_gpu.slime --lib --target web --release --emit-compute --out target/particles
```

The build puts a Wasm module and separate [shader and JavaScript bindings](docs/spec/03-gpu-and-shaders.md) in `target/particles/`.

## File, TCP and database access

Slime includes built-in file, loopback TCP, SQLite and process operations (including `Process.current_dir()`). Declare effects in your code with `uses { Fs }`, `uses { Net }`, `uses { Db }` or `uses { Process }`. Choose the resources each program can access at launch. For example, `slime run read.slime --grant-fs ./data --grant-fs-ro` gives a reader access to one directory (subsequent `--grant-fs` flags reset read-only mode, and unrecognized non-zero `SLIME_GRANT_FS_RO` values fail closed to read-only). Without a grant, OS access to these resources is denied.

Native `--release` executables are stripped by default (pass `--no-strip` to retain symbols). Packages may declare `[package] slime = ">=0.0.8"` for minimum compiler version checks, and `slime check` warns on unknown `slime.toml` keys and stale `slime.lock` files. See the [large-project guide](docs/v0.0.8-slime3d.md) for `--codegen-units auto` fallback when `llvm-split` is absent and `--jit-verify` phase timing.

[Write a file with the CLI and a native executable](docs/v0.0.7-tutorial.md#write-a-file-with-slime-008) · [Runtime grants](docs/spec/04-capabilities-and-worlds.md#runtime-grants) · [API reference](docs/v0.0.7-api-reference.md)

## Catch a double charge

A customer buys three items. The payment commits, the reply gets lost, and the customer retries after another purchase. The broken checkout replies successfully but charges the customer twice.

```sh
python3 -B bench/v06/diff/run.py target/release/slime
```

Slime finds the first extra charge in 196 requests, reduces the case to three purchases and checks a generated regression test against both revisions. The ledger jumps from 7,500 to 12,000 cents. [Follow the Shop and Studio walkthrough](docs/behavior-diff.md) to see which observations the test covers.

## Tools for developers and agents

| Task | Try it from the checkout |
|---|---|
| Inspect the context around a source line | `target/release/slime context examples/07_cpu_gpu.slime:15 --json` |
| Watch a package for edits | `target/release/slime check packages/rate_limiter --watch --json` |
| Run all tests and inspect their dependencies | `target/release/slime test packages/rate_limiter --plan --json` |
| Compare with a fresh run | `target/release/slime test packages/rate_limiter --fresh --all` |

Test reuse is opt-in. [CI plans](docs/ci-planning.md) are advisory. The [agent guide](skills/slime/SKILL.md) covers MCP, and the [workflow examples](docs/workflows.md) cover batched edits, deterministic failures and native, Rust and web library builds.

## Build the seven demos

Run `node tools/build_showcase.mjs` after building the release CLI. The [showcase measurements](bench/v06/showcase/) explain what counts toward each size budget and how to repeat the checks.

- **Five offline demos** appear in `target/showcase/` alongside the ZIP. Explore [Orbit](apps/orbit/) and [Atlas](apps/atlas/) or the three projects pictured above.
- **[Relay](apps/relay/)** uses a local service. Run `node apps/relay/server.mjs` and open a match in two windows.
- **[Editor](apps/slime_editor/)** checks a trusted project through the language server. Run `node apps/slime_editor/server.mjs packages/rate_limiter`.

## Where the preview stands

Draft release kits (Linux x86-64 and macOS ARM64) and `SHA256SUMS` are built and tested by [`.github/workflows/release.yml`](.github/workflows/release.yml). Prior 0.0.8 status is archived in the [0.0.8 report](docs/v0.0.8-report.md), [historical Linux measurements](docs/v0.0.8-linux-development.md), and [release checklist](docs/v0.0.8-roadmap.md#release-decision). Replay checks the recorded case and the supplied expectations. [How replay checks cleanup](docs/workflows.md#rewind-and-slime-prove). Review recordings for sensitive data before sharing them.

- [0.0.8 engineering handoff](docs/v0.0.8-handoff.md) · [0.0.8 semantics](docs/v0.0.8-semantics.md)
- [Compiler architecture and contributor handoff](HANDOFF.md), [distribution](tools/dist/README.md) and [historical benchmarks and design influences](https://github.com/robzilla1738/slime/blob/00f71b1fbb836e10e5a1606d7d5edb51bec4d4f9/README.md#historical-v05-benchmarks)

## Build the website

Slime generates the [homepage](site/home.slime) and [examples](site/examples.slime). Install the Rust WebAssembly target with `rustup target add wasm32-unknown-unknown`, then run `bash tools/build_site.sh`. Serve it with `python3 -m http.server 4173 --bind 127.0.0.1 --directory dist/site` and open [localhost:4173](http://127.0.0.1:4173/).

## Security

Read [SECURITY.md](SECURITY.md) for Slime's supported versions, private vulnerability reporting status, scope rules, and what each safety promise covers ([docs/security/](docs/security/)). Check a toolchain or `slime.lock` against an advisory feed offline with `slime upgrade --advisories docs/security/advisories/index.json --check`.

## License

Dual-licensed under [MIT OR Apache-2.0](LICENSE).
