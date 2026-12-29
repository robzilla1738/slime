# H03 call argument loan review

An independent review found that Core accepted two mutable arguments for
one owner and several read, move and nested-access combinations that Slime
refused. A call's AST node precedes its arguments, so recording every
borrow at that node also rejected legal `(len b)` followed by a mutable
argument. Core now starts each call loan at its argument, keeps it through
the last argument, and compares it with sibling accesses and named view
acquisitions. An unused named view still acquires its loan at creation;
a scalar read ends before the next argument. Reviewer controls in
`formal/semantics/tests/test_call_loans.py`, `test_view_arguments.py` and
`test_nested_argument_views.py` cover both sides.

The same review found a compiler error within Core's subset. A copied
`i32` read from `b.as_mut_slice()[0usize]` was treated as a live view for
the next argument. The call participant checker now carries loans only
when the argument value contains a view or is non-Copy, while preserving
mutable place loans even for Copy scalars. The independent
`call_scalar_last_use.rs` and `call_scalar_place.rs` tests cover both the
legal read and illegal mutable alias. Before the fix, eight of twelve
copied-scalar controls failed E0404. With both fixes, the two new Rust
targets and all 43 inherited borrow/view controls passed. The reviewer
also compared 192 call ordering cases: 152 valid and 40 rejected, with
exact Core/Slime acceptance agreement.

Run from the H03 checkout:

```sh
python3 -B -m unittest discover -s formal/semantics/tests -p 'test_*.py'
cargo test --offline --locked -p slime-check --test call_scalar_last_use \
  --test call_scalar_place --test borrowed_storage --test t05_views
python3 -B formal/semantics/h04_bridge.py --strict \
  --table conformance/table.toml --root . \
  --json-out target/h03/call-loans-features.json
```

The focused review passed at `bc5696ce`: 32 Python tests, 46 Rust tests,
and all 1,048 H04 rows mapped. Full generated qualification must use a
new output directory and a release CLI built after the integration-to-next
sync. The earlier stopped runs do not count toward that result.

That qualification subsequently passed with compiler SHA-256
`51935733325ac309f024263bd29abbeb86b693c8738e59e5b842bbbd4182268f`.
The [post-sync campaign](results/post-sync-campaign.json) reconciles 440
blocks, 1,034,302 exact value matches per engine, and 1,033,009 distinct
nontrapping bodies. Its commands and archived raw reports are in the
[parent evidence page](README.md).
