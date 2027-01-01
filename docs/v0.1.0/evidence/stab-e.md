# Console grants, replay witnesses and package checks

On macOS arm64 with Rust and Cargo 1.100.1, base `a49cf962` failed the blocked dependency traversal with E_MISSING_CAPABILITY. The checker grants Console to test blocks, but MIR only recognized main. The regression at `092e1630` also exposed a missing replay token when both parser cases ran. The ordinary test failed first, with no property metadata.

`e2cc2f49` carries test identities through lowering, native caching and tree shaking. Ordinary exports with test-like names still require explicit Console. Clock still needs a grant, even in a test. `fceea1be` reads the full parser report by unique test name and requires both the ordinary and property cases to fail on the seeded defect. The property must shrink to split 3, reproduce and then pass on clean code. The onboarding check follows the reference link to the generated catalog. The shop lock reflects current sources.

```sh
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=4
cargo test --locked -p slime-mir --test test_console_scope -p slime-cli --test plan_dependencies --no-fail-fast
cargo test --locked -p slime-cli --test forall_prop_e2e --test y01_onboarding --test reproducible_locks --no-fail-fast
cargo clippy --locked -p slime-mir --test test_console_scope -p slime-cli --test forall_prop_e2e --test plan_dependencies -- -D warnings
```

All 14 tests and strict Clippy passed. The CLI tests took 2.71, 3.14, 1.02 and 2.66 seconds respectively across the two runs. MIR adds one set of function IDs per module, populated only for tests. No release size or performance qualification is claimed. Hosted platform checks remain open.
