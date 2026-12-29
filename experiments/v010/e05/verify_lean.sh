#!/bin/sh
# Fail-closed Lean verification for the E05 ownership core.
# Mirrors the repository's other Lean proof gate: refuses to pass when the
# Lean 4 toolchain is absent, forbids escape hatches, builds from clean, and
# audits theorem axioms when the toolchain is available.
set -eu

DIR="$(cd "$(dirname "$0")" && pwd)"

# Use an already-installed Lean 4 toolchain if it is not on PATH (for example
# a pre-existing ~/.elan/toolchains/<toolchain>/bin).  Never installs or
# downloads anything.
if ! command -v lean >/dev/null 2>&1 || ! command -v lake >/dev/null 2>&1; then
  WANT="$(sed 's#^.*:##' "$DIR/lean-toolchain" | tr -d '[:space:]')"
  CANDIDATE="$HOME/.elan/toolchains/leanprover--lean4---$WANT/bin"
  if [ -x "$CANDIDATE/lean" ] && [ -x "$CANDIDATE/lake" ]; then
    PATH="$CANDIDATE:$PATH"
    export PATH
  else
    for d in "$HOME/.elan/toolchains"/leanprover--lean4---*/bin; do
      if [ -x "$d/lean" ] && [ -x "$d/lake" ]; then
        PATH="$d:$PATH"
        export PATH
        break
      fi
    done
  fi
fi

if ! command -v lean >/dev/null 2>&1 || ! command -v lake >/dev/null 2>&1; then
  echo "BLOCKED: Lean 4 toolchain ('lean' and 'lake') is not installed on this host." >&2
  echo "No machine-checked proof claim is made. Install approval belongs to the project owner." >&2
  exit 1
fi

echo "lean_version=$(lean --version)"
echo "lake_version=$(lake --version)"
if grep -En '\b(sorry|admit|axiom|unsafe|partial|native_decide|implemented_by|extern)\b' \
    "$DIR/OwnershipCore.lean"; then
  echo "ERROR: forbidden Lean escape hatch found in OwnershipCore.lean" >&2
  exit 1
fi

cd "$DIR"
lake clean
lake build

AXIOM_LOG="$(mktemp "${TMPDIR:-/tmp}/slime-e05-lean.XXXXXX")"
trap 'rm -f "$AXIOM_LOG"' EXIT
LEAN_PATH="$DIR/.lake/build/lib/lean" lean --stdin >"$AXIOM_LOG" 2>&1 <<'LEAN'
import OwnershipCore
#print axioms Slime.E05.checkStmt_sound
#print axioms Slime.E05.checkProgram_sound
#print axioms Slime.E05.stale_read_rejected
#print axioms Slime.E05.storeView_extends
#print axioms Slime.E05.mem_setLoanFor_self
#print axioms Slime.E05.mem_setLoanFor_of_ne
#print axioms Slime.E05.loansMatch_set
#print axioms Slime.E05.loansMatch_set_two
#print axioms Slime.E05.loansMatch_init
#print axioms Slime.E05.checkStmt_loansMatch
#print axioms Slime.E05.checkProgram_loansMatch
#print axioms Slime.E05.move_bumps_gen
#print axioms Slime.E05.move_blocked_by_loan
#print axioms Slime.E05.move_blocked_by_live_view
#print axioms Slime.E05.mutate_blocked_by_loan
#print axioms Slime.E05.free_blocked_by_loan
#print axioms Slime.E05.no_loan_means_no_view
#print axioms Slime.E05.example_move_with_view_rejected
LEAN
python3 - "$AXIOM_LOG" <<'PY'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text()
allowed = {"propext", "Classical.choice", "Quot.sound"}
found = re.findall(r"'(Slime\.E05\.[^']+)' depends on axioms: \[([^\]]*)\]", text)
unclassified = re.findall(r"'(Slime\.E05\.[^']+)' does not depend on any axioms", text)
total = len(found) + len(unclassified)
if total != 18:
    print(text, file=sys.stderr)
    sys.exit(f"error: expected 18 axiom reports, got {total}")
for name, raw in found:
    axioms = {item.strip() for item in raw.split(",") if item.strip()}
    bad = axioms - allowed
    if bad:
        sys.exit(f"error: theorem {name} depends on disallowed axioms: {sorted(bad)}")
print(f"PASS: axiom audit verified {total}/18 theorems (only standard Lean axioms).")
PY

# Regression check: a move must be blocked while a view of the moved owner is
# live, and the view must not be readable.  This exact program must be rejected
# by the machine-checked checker (checkProgram returns none).
EVAL_LOG="$(mktemp "${TMPDIR:-/tmp}/slime-e05-eval.XXXXXX")"
trap 'rm -f "$AXIOM_LOG" "$EVAL_LOG"' EXIT
if ! LEAN_PATH="$DIR/.lake/build/lib/lean" lean --stdin >"$EVAL_LOG" 2>&1 <<'LEAN'
import OwnershipCore
open Slime.E05
#eval
  match checkProgram init [.alloc 1 1, .borrow 2 1, .move 1 3, .readVar 2] with
  | none => "REJECTED"
  | some _ => "ACCEPTED"
LEAN
then
  echo "ERROR: Lean evaluation of the move+view regression failed to compile:" >&2
  cat "$EVAL_LOG" >&2
  exit 1
fi
EVAL_RESULT="$(tr -d '\r\n"' < "$EVAL_LOG" | sed 's/[[:space:]]*$//')"
if [ "$EVAL_RESULT" != "REJECTED" ]; then
  echo "ERROR: move with a live view must be rejected; Lean evaluated to: $EVAL_RESULT" >&2
  cat "$EVAL_LOG" >&2
  exit 1
fi
echo "PASS: Lean rejects move with live view and stale view read (REJECTED)."
