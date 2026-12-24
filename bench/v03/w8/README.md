# W8 · Embed Lens from an archive

The task is to integrate a parser and stable selection in C11, C++17 and
TypeScript/WebAssembly. The participant receives [the task](task/TASK.md),
an extracted Lens archive and the public checks. Keep this source directory,
the reference solutions and the reviewer's inputs out of the participant
environment.

## Public control

Use Node 22+, clang, clang++, wasm-ld, tar and TypeScript 5.9.3. Use a built
Slime CLI. Set `SLIME` and `TSC` to absolute paths as needed. These commands
use the local compiler and an existing offline installation of TypeScript.

```fish
set -lx TSC "$PWD/apps/lens/web/node_modules/.bin/tsc"
node bench/v03/w8/public.mjs control > target/w8-local.json
node bench/v03/w8/test_public.mjs target/w8-local.json
```

The issuer builds release-mode native and web libraries with the same inputs
as Lens. The generated archive contains the static library and header,
Wasm, JS loader, pinned JS runtime, NodeNext declarations, contract, license
and manifest. Each standalone client runs in its own fresh directory with
only the relevant archive members, public checks and its submitted file.
The TypeScript compiler is a build tool. No UI is linked or imported.
ASan and UBSan instrument both native consumers. The supplied release
library itself remains unchanged and is outside that instrumentation.

The pin covers the contract manifest, W8 contract, Lens source and lock,
task, examples and registration code. The command `public.mjs pin` prints
the computed inventory for review. Ordinary commands verify the checked-in
pin. Any change requires a reviewed new registration before private testing.

## Candidate archive and participant handoff

Use Linux x86-64, a clean checkout of the exact candidate revision and a
separately authenticated SDK produced by `tools/dist/package-linux.sh`.
Verify its published digest and run the installed `slime-verify` first.
Set `SLIME` to its installed binary. The SDK itself does not contain Lens.
The issuer uses that compiler to produce a separate Lens release archive.

```fish
node bench/v03/w8/public.mjs build "$sdk" "$sdk_sha256"
node bench/v03/w8/public.mjs stage "$lens" "$lens_sha256"
node bench/v03/w8/public.mjs check "$lens" "$lens_sha256" "$submission"
```

Use the exact archive path and SHA-256 printed by the first command as
`lens` and `lens_sha256`. Retain that archive, the original SDK and the
full reports. Distribute only the directory printed by `stage`. Use
`check` for the public submission check. Archive SHA-256 binds the actual
tar bytes, including timestamps. Repacking requires another commitment.
A public control lacks release SDK provenance and cannot be registered.

## Private registration

The independent reviewer authors new private checker programs, inputs,
an independent oracle and its exact expected parser and selection results.
Keep all of these in a dedicated directory outside every checkout. Include
a file called `w8-hidden.json` with the following schema.

| Field | Value |
| --- | --- |
| `schema` | `w8-hidden-1` |
| `public_pin_sha256` | SHA-256 of the reviewed `public-pin.json` bytes |
| `archive_sha256` | SHA-256 of the exact Lens archive |
| `nonce` | 32 independent random bytes encoded as lowercase hex |
| `files` | Every private regular file except this manifest, each with `path`, `sha256`, `role` |
| `oracle_argv` | Argument array naming the registered oracle and input paths exactly |
| `clients` | Three entries in order, each with `client`, `argv` and `pass_exit_code` equal to 0 |

Use relative paths with forward slashes. Register one distinct file per
role `inputs`, `oracle`, `expected`, `C11`, `C++17`, `TypeScript/WASM`.
Additional files have role `support`. Use the last three names in that order
for clients. Each client argument array must identify its own checker,
the inputs and the answers as separate arguments. The reviewer separately
runs the oracle and compares its output byte for byte to the answers.
Check independence, sanitizer options, input lifetimes, memory growth and
semantic coverage before accepting a submission. Registration never executes
commands from a manifest.

```fish
node bench/v03/w8/registration.mjs register "$private_dir" "$lens" "$lens_sha256" "$sdk" "$sdk_sha256" > "$commitment"
node bench/v03/w8/registration.mjs verify "$private_dir" "$lens" "$lens_sha256" "$sdk" "$sdk_sha256" "$commitment"
```

Keep the dated commitment outside the private directory. Publish only
the commitment before revealing tests. It contains no private filenames,
commands or answers. The reviewer verifies it again before scoring.
Digests establish byte identity. Independent authorship, secrecy,
release authority and the timing of registration need reviewer evidence.

## Scoring

Use the [W8 method](../../../docs/v0.3-w8-review.md). Scripted controls
have no participant time or comparative verdict.
