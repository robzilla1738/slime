# Offline package upgrade checks

Run from the repository root with Python 3.11+, a built Slime CLI, LLVM 23 and a native linker.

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

This models **offline recovery when the original source disappears**. It does not exercise a registry's yanked-version metadata, remote publication, third-party adoption or a cross-toolchain binary reproducibility guarantee.
