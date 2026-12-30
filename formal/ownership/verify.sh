#!/usr/bin/env bash
# Fail-closed Lean 4 verification gate for formal/ownership (C02).
# Never installs or downloads anything. Discovers an already-installed Lean 4
# toolchain via PATH, $LEAN_BIN, or ~/.elan/toolchains.
set -euo pipefail

DIR="$(cd "$(dirname "$0")" && pwd)"

if ! command -v lean >/dev/null 2>&1 || ! command -v lake >/dev/null 2>&1; then
  if [ -n "${LEAN_BIN:-}" ] && [ -x "$LEAN_BIN/lean" ] && [ -x "$LEAN_BIN/lake" ]; then
    PATH="$LEAN_BIN:$PATH"
    export PATH
  else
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
fi

if ! command -v lean >/dev/null 2>&1 || ! command -v lake >/dev/null 2>&1; then
  echo "BLOCKED: Lean 4 toolchain ('lean' and 'lake') is not installed on this host." >&2
  echo "Set LEAN_BIN=/path/to/lean-4.33.1/bin or install Lean 4.33.1 (owner approval required)." >&2
  exit 1
fi

echo "lean_version=$(lean --version)"
echo "lake_version=$(lake --version)"

# 1. Escape-hatch scan across all Lean code (comments stripped so docs can explain rules).
python3 - "$DIR" <<'PY'
import pathlib, re, sys
root = pathlib.Path(sys.argv[1])
pat = re.compile(r"\b(sorry|admit|axiom|opaque|noncomputable|unsafe|partial|native_decide|implemented_by|extern|ofReduceBool|trustCompiler|sorryAx|panic!|unreachable!|elab|macro|run_cmd|meta|set_option)\b")
def strip_comments(src: str) -> str:
    out = []
    i = 0
    n = len(src)
    depth = 0
    while i < n:
        if depth == 0 and src[i:i+2] == "--":
            while i < n and src[i] != "\n":
                i += 1
        elif src[i:i+2] == "/-":
            depth += 1
            i += 2
        elif depth > 0 and src[i:i+2] == "-/":
            depth -= 1
            i += 2
        elif depth == 0:
            out.append(src[i])
            i += 1
        else:
            if src[i] == "\n":
                out.append("\n")
            i += 1
    return "".join(out)

files = sorted(list(root.glob("*.lean")) + list((root / "Ownership").glob("*.lean")))
hits = []
for f in files:
    code = strip_comments(f.read_text(encoding="utf-8"))
    for lineno, line in enumerate(code.splitlines(), 1):
        for m in pat.finditer(line):
            hits.append(f"{f.relative_to(root)}:{lineno}: {m.group(1)}")
if hits:
    print("ERROR: forbidden Lean escape hatch token(s) found:", file=sys.stderr)
    for h in hits:
        print("  " + h, file=sys.stderr)
    sys.exit(1)
print(f"PASS: escape-hatch scan clean across {len(files)} Lean files (0 hits).")
PY

# 2. Clean build of both proof library and extracted native checker binary.
cd "$DIR"
lake clean
lake build Ownership slime-ownership-checker

# 3. Independent kernel double-check with leanchecker (when shipped in toolchain).
if command -v leanchecker >/dev/null 2>&1; then
  LEAN_PATH="$DIR/.lake/build/lib/lean" leanchecker Ownership
  echo "PASS: leanchecker independently re-verified Ownership."
else
  echo "WARN: leanchecker not found in toolchain bin; skipping independent kernel replay." >&2
fi

# 4. Dynamic #print axioms audit over every public theorem in Ownership/*.lean.
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/slime-c02-verify.XXXXXX")"
trap 'rm -rf "$TMP_DIR"' EXIT

python3 - "$DIR" "$TMP_DIR/audit.lean" <<'PY'
import pathlib, re, sys
root = pathlib.Path(sys.argv[1])
out_path = pathlib.Path(sys.argv[2])
ns_re = re.compile(r"^\s*namespace\s+([A-Za-z0-9_.]+)\s*$", re.M)
thm_re = re.compile(r"^\s*(?:@\[[^\]]*\]\s*)*(?:theorem|lemma)\s+([A-Za-z0-9_']+)\b", re.M)
theorems = []
for f in sorted((root / "Ownership").glob("*.lean")):
    text = f.read_text(encoding="utf-8")
    ns_m = ns_re.search(text)
    ns = ns_m.group(1) if ns_m else ""
    for m in thm_re.finditer(text):
        full = f"{ns}.{m.group(1)}" if ns else m.group(1)
        theorems.append(full)
lines = ["import Ownership"] + [f"#print axioms {t}" for t in theorems]
out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
(out_path.parent / "expected_count.txt").write_text(str(len(theorems)), encoding="utf-8")
print(f"Auditing {len(theorems)} public theorems...")
PY

EXPECTED_COUNT="$(cat "$TMP_DIR/expected_count.txt")"
LEAN_PATH="$DIR/.lake/build/lib/lean" lean "$TMP_DIR/audit.lean" >"$TMP_DIR/axioms.log" 2>&1

python3 - "$TMP_DIR/axioms.log" "$EXPECTED_COUNT" <<'PY'
import pathlib, re, sys
text = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
expected = int(sys.argv[2])
allowed = {"propext", "Classical.choice", "Quot.sound"}
found = re.findall(r"'([^']+)' depends on axioms: \[([^\]]*)\]", text)
unclassified = re.findall(r"'([^']+)' does not depend on any axioms", text)
total = len(found) + len(unclassified)
if total != expected:
    print(text, file=sys.stderr)
    sys.exit(f"ERROR: expected {expected} axiom reports, got {total}")
bad_any = False
for name, raw in found:
    axioms = {item.strip() for item in raw.split(",") if item.strip()}
    bad = axioms - allowed
    if bad:
        print(f"ERROR: theorem {name} uses disallowed axioms: {sorted(bad)}", file=sys.stderr)
        bad_any = True
if bad_any:
    sys.exit(1)
print(f"PASS: axiom audit verified {total}/{expected} theorems (only standard Lean axioms).")
PY

# 5. Extracted native Lean checker self-test (exact compiled proved functions).
"$DIR/.lake/build/bin/slime-ownership-checker" self-test

# 6. Mutation controls proving the guards are load-bearing (broken rules accept unsafe cases).
cat >"$TMP_DIR/mutants.lean" <<'LEAN'
import Ownership
open Slime.Ownership Slime.Ownership.Safety

def mutantNoStoreLoan (cs : CheckState) (s : Stmt) : Option CheckState :=
  match s with
  | .storeView container view =>
      match cs.env container, cs.env view with
      | .owned rc _, .view srcs _ =>
          if !cs.live rc then none else some (cs.setStored rc (srcs ++ cs.stored rc))
      | _, _ => none
  | _ => checkStmt cs s

def mutantNoWriteConflict (cs : CheckState) (s : Stmt) : Option CheckState :=
  match s with
  | .writeOwner v path =>
      match cs.env v with
      | .owned r _ => if !cs.live r then none else some (cs.setEpoch r (bumpEpochFn cs.indices (cs.epoch r) { path := path }))
      | _ => none
  | _ => checkStmt cs s

def mutantNoMoveLoan (cs : CheckState) (s : Stmt) : Option CheckState :=
  match s with
  | .move src dst =>
      match cs.env src with
      | .owned r isLin =>
          if !cs.live r || !bindingIsUnbound (cs.env dst) then none
          else some (((cs.setEnv src .unbound).setEnv dst (.owned r isLin)).setEpoch r (bumpEpochAll (cs.epoch r)))
      | _ => none
  | _ => checkStmt cs s

def mutantAllowLinearDrop (cs : CheckState) (s : Stmt) : Option CheckState :=
  match s with
  | .drop v =>
      match cs.env v with
      | .owned r true => some ((cs.setEnv v .unbound).setLive r false)
      | _ => checkStmt cs s
  | _ => checkStmt cs s

def runWith (step : CheckState → Stmt → Option CheckState) : CheckState → List Stmt → Option CheckState
  | cs, [] => some cs
  | cs, s :: rest => match step cs s with | none => none | some cs1 => runWith step cs1 rest

def main : IO UInt32 := do
  let pStore : List Stmt := [.alloc 0 0 false, .alloc 1 1 false, .borrow 2 0 [] false none none, .storeView 1 2, .drop 2, .writeOwner 0 []]
  let pWrite : List Stmt := [.alloc 0 0 false, .borrow 1 0 [] false none none, .writeOwner 0 []]
  let pMove  : List Stmt := [.alloc 0 0 false, .borrow 1 0 [] false none none, .move 0 2]
  let pLin   : List Stmt := [.alloc 0 0 true, .drop 0]
  let cases := [
    ("mutant_no_store_loan",     (checkProgram (initCheck 0) pStore).isNone && (runWith mutantNoStoreLoan (initCheck 0) pStore).isSome),
    ("mutant_no_write_conflict", (checkProgram (initCheck 0) pWrite).isNone && (runWith mutantNoWriteConflict (initCheck 0) pWrite).isSome),
    ("mutant_no_move_loan",      (checkProgram (initCheck 0) pMove).isNone  && (runWith mutantNoMoveLoan (initCheck 0) pMove).isSome),
    ("mutant_allow_linear_drop", (checkProgram (initCheck 0) pLin).isNone   && (runWith mutantAllowLinearDrop (initCheck 0) pLin).isSome)
  ]
  for (name, ok) in cases do
    if !ok then
      IO.eprintln s!"FAIL mutant control: {name}"
      return 1
  IO.println s!"PASS: {cases.length}/{cases.length} mutation controls confirm guards are load-bearing."
  return 0
LEAN
LEAN_PATH="$DIR/.lake/build/lib/lean" lean --run "$TMP_DIR/mutants.lean"

# 7. Real proof-mutation check: removing `noLoanOnRegion` from `Safety.checkStmt.drop`
#    in a temp copy MUST fail to type-check `Ownership/Safety.lean`.
MUT_SAFETY="$TMP_DIR/Safety_mutant.lean"
python3 - "$DIR/Ownership/Safety.lean" "$MUT_SAFETY" <<'PY'
import pathlib, sys
src = pathlib.Path(sys.argv[1]).read_text(encoding="utf-8")
old = "if !cs.live r || !noLoanOnRegion cs.loans r then none"
new = "if !cs.live r then none"
if src.count(old) < 1:
    sys.exit("ERROR: mutation anchor not found in Ownership/Safety.lean")
pathlib.Path(sys.argv[2]).write_text(src.replace(old, new, 1), encoding="utf-8")
PY
if LEAN_PATH="$DIR/.lake/build/lib/lean" lean "$MUT_SAFETY" -o "$TMP_DIR/Safety_mutant.olean" >/dev/null 2>&1; then
  echo "FAIL: mutated Safety.lean (removed drop live-loan guard) unexpectedly type-checked!" >&2
  exit 1
fi
echo "PASS: real proof-mutation control (removed drop live-loan guard fails Lean kernel check)."
