# Offline package upgrade checks

Run from the repository root with Python 3.11+, OpenSSL 3 or newer, a built Slime CLI, LLVM 23, a native linker, a C++17 compiler and Cargo with stable Rust.

```fish
python3 -B bench/v008/packages/verify.py target/release/slime
```

The runner needs local loopback to exercise the native Dispatch service. It uses `--offline` for checks, builds and tests. Package installation and contract comparison use only explicit local paths. No source tree or registry is updated. Each client gets a temporary workspace and its own compiler cache.

| Library | Application | Behavior under test |
| --- | --- | --- |
| [order_policy](../../../packages/order_policy) | [Slime Importer](../../../apps/slime_importer) | Build the WebAssembly library and run all importer tests in a fresh VM, including overflow and UTF-8 boundaries |
| [dispatch_score](../../../packages/dispatch_score) | [Dispatch server](../../../apps/dispatch/server) | Build and run the native server against a new database, reserve the lower-ID tied point and retry the same request |

The runner copies each existing application entry point. It changes the manifest's local dependency to a vendor pin and preserves its capability declaration. The candidate version numbers belong only to temporary copies of the libraries. They are independent of the compiler version.

1. Vendor the original 0.1.0 source. Verify the dependency hash against the application's checked-in lockfile.
2. Add a public helper in 0.1.1. Confirm the old pin blocks the replacement with `E0213`. Require `upgrade-diff --repin` to accept the additive API on both native and web without modifying either client. Confirm a real pin change with the stale lock fails with `E0221`, then regenerate and test the client.
3. Rename a used export in 0.2.0. Require a breaking contract report and an `E0203` diagnostic naming the missing item and pointing into the original client. Update the import and call sites in a separate copy. Rebuild and repeat the behavioral checks.
4. Start a new workspace with the original lock and only the newer dependency installed. Demand `E0202` for the missing exact version. Restore the original from the verified vendor archive. Rebuild with `--locked`, then regenerate independently in a third directory. Require identical lockfile, package and artifact SHA-256 values across all three baseline builds.
5. Modify the cached dependency bytes. Check for `E0221` and verify the installer refuses to overwrite divergent sources under the same version. Check both the lock and archive remain intact.

The command writes one JSON line identifying the compiler, followed by one per completed client. Check the process exit status as well as the lines. SHA-256 comparisons are within the same host and toolchain.

## Signed local registry withdrawal and recovery

The harness also creates an isolated static registry for each library, signs the real package digest using an ephemeral Ed25519 fixture key, then adds the package with a pinned public key. Use the shorter command below to exercise this part alone without native or Wasm builds.

```fish
python3 -B bench/v008/packages/verify.py target/debug/slime --registry-only
```

For a local registry you maintain, the CLI accepts the following commands. Run the client commands from the package directory. Use an absolute registry path if adding to a different client with `--path`.

```fish
slime add order_policy@0.1.0 --registry "$registry" --pubkey "$public_key"
slime yank order_policy@0.1.0 --registry "$registry"
slime check . --locked --offline
slime restore order_policy
slime check . --locked --offline
```

- **Withdrawal** creates an empty `index/order_policy@0.1.0.yanked` marker alongside the index. Repeating the command is safe. It leaves the index, signed source, client manifests, caches and locks intact. Retain markers when copying the registry. New adds must select another version.
- **Existing clients** can continue checking their cached signed version offline. The registry is consulted at installation and restoration. A bare cache copy without a matching signed lock cannot authorize a new registry dependency.
- **Recovery** requires a direct registry dependency and an existing matching signed lock. `slime restore NAME` reads the registry specified by the manifest, verifies the exact package, version, digest, signing key and signature, and populates a missing cache without changing the manifest or lockfile. A divergent cache is rejected. An unavailable registry requires an archived copy for recovery.
- **Scope** is a local static directory. Access to its files controls who can withdraw a release. Withdrawal prevents new selection and does not revoke signatures or disable existing clients. The separate missing-version test covers source disappearance. Remote publication, external adoption and cross-toolchain reproducibility remain outside these checks.

## Two libraries in one process

Run the mixed-language checks independently from the repository root with the command below. This path uses local source files and Rust path dependencies only. It needs neither loopback nor a registry. Set `CXX` to the C++ driver executable when `c++` is unavailable.

```fish
python3 -B bench/v008/packages/verify.py target/debug/slime --foreign-only
```

The [C++17 program](client.cpp) includes both generated C headers. The [Rust program](client.rs) forbids unsafe code and uses both generated safe Rust crates. Each final executable links both Slime libraries. The two programs independently report the conflict, unchanged and negative-order decisions followed by the winning point ID and squared distance. The closed point and the point without capacity must both lose.

The harness keeps one build tree per language and makes changes only to temporary copies. These are development edits at the same package version. A normal run includes this campaign before the Slime application checks.

| Revision | Expected output | Required evidence |
| --- | --- | --- |
| Original | `4 2 3 7 1` | Both hosts link and execute |
| Change conflict decision code | `9 2 3 7 1` | Same C++ object, unchanged generated headers and Rust wrappers |
| Reverse the tie rule | `9 2 3 11 1` | Both executables pick up the new implementation |
| Rename each exported operation in turn | `9 2 3 11 1` after each migration | Stale C++ source, retained object link and Rust consumer each fail for the removed name before migration |
| Restore policy | `4 2 3 11 1` | Original policy digest, bindings and object recovered |
| Restore scoring | `4 2 3 7 1` | Original scoring digest, bindings and object recovered |

Every transition also reruns the previously linked executables and requires their original outputs. Cargo uses a frozen lockfile after initial offline resolution. The JSON line records the per-stage consumer and object digests, observed outcomes and rejected APIs. The hosts are repository fixtures and do not establish external adoption or cross-host binary reproducibility.
