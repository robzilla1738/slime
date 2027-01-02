# Q06 · `packages/hal/mmio` verification (already closed in `157f2023`)

Re-checked `packages/hal/mmio` on `63495054` to verify no remaining in-package metadata, obligation, or test gap. No package source edits were needed.

- `packages/hal/mmio/src/lib.slime` already carries `@slime-obligation` tags (`hal_mmio.align_u32`, `hal_mmio.volatile_read_u32`, `hal_mmio.volatile_write_u32`) plus matching C tags in `packages/hal/mmio/slime_mmio.h`, and 1 in-package test (`mmio u32 register address contract rejects null and unaligned addresses`).
- `slime check packages/hal/mmio --offline`, `slime verify packages/hal/mmio --json`, `slime test packages/hal/mmio --offline --no-record --json`, and `ecosystem_audit.audit_package` all passed.

## Verification

macOS arm64 (Darwin 27.3), Python 3.15.3, base `63495054`.

```sh
"$SLIME" check packages/hal/mmio --offline
"$SLIME" verify packages/hal/mmio --json
"$SLIME" test packages/hal/mmio --offline --no-record --json
```

- `check`: `ok: package hal_mmio (1 package(s) checked, 0 errors)`.
- `verify`: `total_obligations=5, declared_valid_count=1, runtime_checked_count=4, unproven_count=0, failed_count=0, violations=[]`.
- `test`: `passed=1, failed=0, executed=1`.
- `ecosystem_audit.audit_package`: `trusted=True, check_ok=True, verify_ok=True, test_ok=True, tests_executed=1, license='MIT OR Apache-2.0', slime_requirement='>=0.0.10', has_readme=True`.
- Note: `slime audit --trusted packages/hal/mmio --json` still lists the two package-local C shims (`slime_hal_mmio_read_u32`, `slime_hal_mmio_write_u32`) under `unregistered_externs`, which is expected outside `runtime/contracts/`.
- Still open: 5 external projects with owner permission and outside package maintainers.
