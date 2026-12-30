# Slime

**[slimelang.org](https://slimelang.org)** · [Playground](https://slimelang.org/playground.html) · [Build it](#try-slime-from-source) · [Language reference](docs/spec/00-overview.md)

Slime is a new programming language for small native and web programs: games, simulations, audio, tools and libraries. It compiles to machine code, WebAssembly and GPU shaders. There is no garbage collector, and you don't write lifetime annotations.

> [!WARNING]
> **Slime is experimental.** The compiler can generate incorrect code, and the syntax, libraries and package format still change. Try it with code you trust, and keep it away from production and important data.

## See it run

Each picture opens a program written in Slime. Nothing to install.

| [Apex Vela](https://slimelang.org/demos/apex_vela.html) | [Studio](https://slimelang.org/demos/studio.html) | [Undertow](https://slimelang.org/demos/undertow.html) |
|:---:|:---:|:---:|
| [![Title screen of a racing game, with cars passing a grandstand](docs/art/apex_vela.webp)](https://slimelang.org/demos/apex_vela.html) | [![Drops of ink over a black sea, above a keyboard and sliders](docs/art/studio.webp)](https://slimelang.org/demos/studio.html) | [![Black and green ink folding into white water](docs/art/undertow.webp)](https://slimelang.org/demos/undertow.html) |
| Race nineteen rivals. Needs WebGPU. | Every drop is a note. Drag one to change the tune. | Stir ink into water, then replay it bit for bit. |

There's more to play with: throw jelly around in [Physics](https://slimelang.org/demos/physics.html), play the [PolySynth](https://slimelang.org/demos/synth.html), shoot blobs in [Asteroids](https://slimelang.org/demos/asteroids.html), or drop a log file into [Lens](https://slimelang.org/demos/lens/), which reads it without uploading it. In the [Playground](https://slimelang.org/playground.html) you can write Slime and run it in the browser.

The original versions are in [apps](apps/). The ones on the website have changed since.

## One function for the CPU and the GPU

Mark a function `@cpu_gpu` and Slime can compile it for both. This one moves a particle under gravity, and the test runs it on the CPU like any other function.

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

A web build of the [full example](examples/07_cpu_gpu.slime) writes a WebAssembly module, a compute shader and the JavaScript that connects them. Your page picks which one runs. GPU arithmetic can round differently from the CPU, so test on the devices you care about. [CPU and GPU guide](docs/spec/03-gpu-and-shaders.md)

## Packages ask for permission

Say your app uses `tidy_text`, a package that lines up columns, and an update starts reading files. The next check stops:

```text
error[E0221]: capability escalation in dependency `tidy_text` (`tidy_text`):
  requires [Fs], not granted by `app`
```

If you agree, grant file access to that one package in your `slime.toml`, and add `uses { Fs }` to your public functions that call it.

```toml
[dependencies]
tidy_text = { path = "../tidy_text", capabilities = ["Fs"] }
```

File access is also off when the program starts. Until you pass a folder, such as `--grant-fs ./data --grant-fs-ro`, every file operation returns `PermissionDenied`. Databases and the network have their own switches, and 0.0.8 only opens network connections on your own machine.

**The limit:** Slime can't see inside C code. A package that calls C has to say `trusted = true`, and you have to accept it with `allow_trusted = true`. After that, the C code can do anything your program can. [Permissions reference](docs/spec/04-capabilities-and-worlds.md)

## Save a crash, then check the fix

This function crashes when someone orders more than you have. Save it as `shop.slime`.

```slime
pub fn remaining(stock: u32, qty: u32) -> u32 {
    stock - qty
}
```

Run it with 2 in stock and an order for 5. Slime stops on the overflow and saves the run.

```console
$ slime run shop.slime --fn remaining --arg u32:2 --arg u32:5 --save-run crash.slimerun
error: vm trap IntegerOverflow (1): 2 - 5 overflowed u32 (saved .slimerun: crash.slimerun)
```

Copy the file to `fixed.slime`, add `if qty > stock { return stock }` as the first line of the function, and replay the same crash against it.

```console
$ slime prove crash.slimerun --original shop.slime --source fixed.slime --expect u32:2
FIXED FOR CASE: remaining returned the expected U32(2)
```

A fix that doesn't work prints `STILL BROKEN`. `slime keep` turns the saved run into a regular test.

**The limits:** this checks one recorded case, so write tests for the others. You have to turn on saving before the crash happens. If the program read files or used the network, `prove` usually answers `INCONCLUSIVE`. Recordings contain your program's data, so look before you share one. [Replay guide](docs/workflows.md#rewind-and-slime-prove)

## Try Slime from source

`main` holds Slime 0.0.8, which has no download yet. You need Git, [Rust](https://rustup.rs) 1.98 or newer and a C compiler such as Clang. The supported systems are Apple silicon Macs and x86-64 Linux.

```sh
git clone https://github.com/robzilla1738/slime.git
cd slime
cargo build --locked --release -p slime-cli
target/release/slime --version
target/release/slime test examples/01_hello_math.slime
target/release/slime test examples/07_cpu_gpu.slime
```

You should see `slime 0.0.8`, then three passing tests and one passing test. Now put `slime` on your path and start a project:

```sh
export PATH="$PWD/target/release:$PATH"
cd ..
slime new hello
slime run hello
slime build hello --release --out out
./out/hello
```

Both the run and the finished program print `42`. The code is in `hello/main.slime`.

<details>
<summary><b>Build for the web and the GPU</b></summary>

Install LLVM 23 with Clang and `wasm-ld` ([setup notes](tools/dist/README.md#prerequisites)), then run this from the `slime` folder:

```sh
target/release/slime build examples/07_cpu_gpu.slime --lib --target web --release --emit-compute --out target/particles
```

`target/particles/` now has the WebAssembly module, the shader and the JavaScript bindings.

</details>

<details>
<summary><b>Build the demos</b></summary>

With LLVM 23 and Node 24 installed, run `node tools/build_showcase.mjs`. It writes five pages to `target/showcase/` that work offline: Apex Vela, Studio, Undertow, [Orbit](apps/orbit/) and [Atlas](apps/atlas/).

Two more need a local server, which the same command prepares:

- `node apps/relay/server.mjs` starts [Relay](apps/relay/), a two-player game. Open it in two windows.
- `node apps/slime_editor/server.mjs packages/rate_limiter` opens a package in the [Slime editor](apps/slime_editor/).

For a program with a map, a server and a database, follow [Dispatch](apps/dispatch/).

</details>

Older builds: [0.0.6](docs/v0.0.6-release.md) has downloads for Mac and Linux, and a [ZIP of offline demos](https://github.com/robzilla1738/slime/releases/download/v0.0.6/Slime-offline-demos.zip). It is newer than the release named 0.4.0, because the version numbers were reset.

## What comes with it

One `slime` command does all of this. Run these from the `slime` folder.

| To do this | Run |
|---|---|
| Check code as you edit | `slime check packages/rate_limiter --watch` |
| Run a package's tests | `slime test packages/rate_limiter` |
| Format a file | `slime fmt FILE` |
| Explain an error code | `slime explain E0315` |
| Show the code around a line | `slime context examples/07_cpu_gpu.slime:15` |
| See what takes up space in a build | `slime size FILE` |
| Compare two versions of a program | [behavior diff](docs/behavior-diff.md) |

There is a [VS Code extension](editors/vscode-slime/), and coding agents can use `slime guide` and `slime mcp`.

## How fast is it?

Small tools written in Slime, against the ones people already use. Times are medians in milliseconds and include starting the program.

| Job | Slime | Compared with |
|---|---:|---|
| Filter 15 MB of JSON ([runs](bench/slimejq/)) | 7.9 | bjq 17.6, jaq 240, jq 261 |
| Search a 50 MB log ([runs](bench/slimegrep/)) | 11.4 | bgrep 18.6, ripgrep 42.3 |
| Add up a column of a 129 MB CSV ([runs](bench/slimecsv/)) | 65.0 | Polars 258 (116 without starting Python), DuckDB 295 |

The Slime tools do far less than the tools they race. Against Rust, Slime is still behind: on [the same programs](bench/results.json) written in both, it takes from about the same time to 45% longer than the fastest Rust version. [See every race](https://slimelang.org/benchmarks.html), including one that Slimecsv loses.

## Find your way around

| Read | For |
|---|---|
| [Language reference](docs/spec/00-overview.md) | Types, memory, GPU code, permissions, packages |
| [Ten-minute tutorial](docs/v0.0.7-tutorial.md) | Write a file, build a small service, break it, and check the fix against a recording |
| [Workflows](docs/workflows.md) | Testing, replay, and libraries for C, Rust and the web |
| [Error codes](docs/errors.md) | What a compiler error means |
| [Examples](examples/), [packages](packages/), [apps](apps/) | Code to read and change |
| [0.0.8 report](docs/v0.0.8-report.md) | What was tested, and what is still open |
| [Contributor handoff](HANDOFF.md) | Working on the compiler |

Files named after older versions in `docs/` are records of that version.

## License

`MIT OR Apache-2.0`, as declared in [Cargo.toml](Cargo.toml). The MIT text is in [LICENSE](LICENSE).
