# Y11 · Clean-room `DesktopWindow` handle checks

Closed the 5 remaining `E0310` static refusals (`op.713`, `op.717`, `op.721`, `op.722`, `op.723`) in `tools/s03_frontend/checker.py` without reading `conformance/table.toml` or hardcoding failing method names.

- **Cause:** `contracts/v007_ops.toml` `[[ops]]` lists legacy `Window.*` signatures (`clear`, `draw_image`, `measure_text`, `a11y_commit(nodes, focus_id)`, `menu_set`), whereas `[[builtins]]` (`kind = "handle"`, `receiver = "DesktopWindow"`) defines the actual checked handle surface (`clear_color`, `text_width`, 1-arg `a11y_commit(focus_id)`, `menu_commit`, and no `draw_image`). `crates/slime-check/src/builtin_table.rs:360` checks handles against `[[builtins]]`, while `tools/s03_frontend/checker.py` previously did not.
- **Fix:** Added `_load_handle_methods()`, `_count_call_args()`, and lexically scoped `DesktopWindow` handle tracking from `Desktop.open(...)` (both `let` bindings and `match Desktop.open(...) { Ok([mut] v) => ... }` arms, clearing on non-handle shadowing and exiting arm/block scope so unrelated `Ok(v)` arms are unaffected).
- **TDD:** Added failing regression tests first in `abfa9762` (`tools/s03_frontend/tests/test_desktop_window_handles.py`; 6 failures before fix, 2 controls passing).

## Host and verification

macOS arm64 (Darwin 27.3), Python 3.15.3, base `63495054`.

```sh
python3 -B -m unittest discover -s tools/s03_frontend/tests -p 'test_*py' -v
python3 -B tools/s03_frontend/run_conformance.py
```

- Unit tests: **9/9 OK** (0.067 s), including `test_frontend_never_reads_conformance_table` and `test_desktop_match_arm_binding_does_not_leak_to_later_ok_v`.
- Conformance (`tools/s03_frontend/conformance_report.json`):
  - Before: `1069/1090` (`98.07%`), static refusals **`13/18`**, traps `33/33`, works `1023/1039`, negative controls `10/10`.
  - After: **`1079/1095` (`98.54%`)**, static refusals **`18/18`**, traps **`35/35`**, works **`1026/1042`**, negative controls **`10/10`**, 0 handle regressions (`library.op.710` verified passing).
- Still open: 16 `works` mismatches (`14` `E0211` stdlib/import/builtin gaps, `1` `E0407` ownership move/copy) and external outside-contributor trial.
