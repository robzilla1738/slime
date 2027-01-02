# Y11 · Clean-room `DesktopWindow` handle checks

Closed the 5 remaining `E0310` static refusals (`op.713`, `op.717`, `op.721`, `op.722`, `op.723`) in `tools/s03_frontend/checker.py` without reading `conformance/table.toml` or hardcoding failing method names.

- **Cause:** `contracts/v007_ops.toml` `[[ops]]` lists legacy `Window.*` signatures (`clear`, `draw_image`, `measure_text`, `a11y_commit(nodes, focus_id)`, `menu_set`), whereas `[[builtins]]` (`kind = "handle"`, `receiver = "DesktopWindow"`) defines the actual checked handle surface (`clear_color`, `text_width`, 1-arg `a11y_commit(focus_id)`, `menu_commit`, and no `draw_image`). `crates/slime-check/src/builtin_table.rs:360` checks handles against `[[builtins]]`, while `tools/s03_frontend/checker.py` previously did not.
- **Fix:** Added `_load_handle_methods()`, `_count_call_args()`, and lexically scoped `DesktopWindow` handle tracking from `Desktop.open(...)` (both `let w = Desktop.open(...)?` and `let w = match Desktop.open(...) { Ok(v) => v, ... }` where `Ok(v)` arms yield bare `v`). Match-arm tracking compares paren/bracket depth against the enclosing match body's depth (so commas inside call arguments keep `arm_expr_bindings` live and nested matches inside call arguments still parse their arms), detects newline-separated arm headers via `_find_match_arm_arrow`, and shadows pattern-bound locals in non-Desktop and non-`Ok` match arms so outer handles never leak into shadowed bindings.
- **TDD:** Added failing regression tests first in `abfa9762` (`tools/s03_frontend/tests/test_desktop_window_handles.py`; 6 failures before fix, 2 controls passing) and merged independent review tests `83c5d1b1` (`tools/s03_frontend/tests/test_helium_review_window_handles.py`; 5 failures before follow-up fix, 3 passing).

## Host and verification

macOS arm64 (Darwin 27.3), Python 3.15.3, base `63495054`.

```sh
python3 -B -m unittest discover -s tools/s03_frontend/tests -p 'test_*py' -v
python3 -B tools/s03_frontend/run_conformance.py
```

- Unit tests: **17/17 OK** (including `test_frontend_never_reads_conformance_table`, `test_desktop_match_arm_binding_does_not_leak_to_later_ok_v`, and all 8 tests in `test_helium_review_window_handles.py`).
- Conformance (`tools/s03_frontend/conformance_report.json`):
  - Before: `1069/1090` (`98.07%`), static refusals **`13/18`**, traps `33/33`, works `1023/1039`, negative controls `10/10`.
  - After: **`1079/1095` (`98.54%`)**, static refusals **`18/18`**, traps **`35/35`**, works **`1026/1042`**, negative controls **`10/10`**, 0 handle regressions (`library.op.710` verified passing).
- Still open: 16 `works` mismatches (`14` `E0211` stdlib/import/builtin gaps, `1` `E0407` ownership move/copy) and external outside-contributor trial.
