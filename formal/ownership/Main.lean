import Ownership

/-!
# Main — Extracted native Lean 4 ownership checker CLI

Directly executes the proved functions `Slime.Ownership.Safety.checkProgram`,
`Slime.Ownership.Safety.checkScopeExit`, `Slime.Ownership.Safety.execProgram`,
`Slime.Ownership.CoreSlimeCheck.checkCoreProgram`,
`Slime.Ownership.Tables.tableGet`/`tablePairMut`, and
`Slime.Ownership.Concurrency.checkChanSend`/`allTasksDisjoint`.

Zero `partial`, zero `unsafe`, zero `sorry`, zero external packages.
All parsers use explicit structural fuel.
-/

open Slime.Ownership
open Slime.Ownership.Safety
open Slime.Ownership.CoreSlimeCheck

-- ---------------------------------------------------------------------------
-- Minimal fuel-bounded S-expression parser for H03 `.core` programs

inductive SExpr where
  | atom (s : String)
  | list (xs : List SExpr)
  deriving Repr

def stripComments (src : String) : String :=
  let lines := src.splitOn "\n"
  let cleaned := lines.map (fun line =>
    match line.splitOn ";" with
    | [] => ""
    | head :: _ => head)
  String.intercalate "\n" cleaned

def tokenizeChars : List Char → List Char → List String
  | [], [] => []
  | [], acc => [String.ofList acc.reverse]
  | c :: cs, acc =>
      if c == ' ' || c == '\t' || c == '\n' || c == '\r' then
        if acc.isEmpty then tokenizeChars cs []
        else String.ofList acc.reverse :: tokenizeChars cs []
      else if c == '(' || c == ')' then
        let tok := String.ofList [c]
        if acc.isEmpty then tok :: tokenizeChars cs []
        else String.ofList acc.reverse :: tok :: tokenizeChars cs []
      else
        tokenizeChars cs (c :: acc)

def tokenize (src : String) : List String :=
  tokenizeChars (stripComments src).toList []

def parseSExprFuel : Nat → List String → Option (SExpr × List String)
  | 0, _ => none
  | _ + 1, [] => none
  | fuel + 1, "(" :: rest => parseListFuel fuel [] rest
  | _ + 1, ")" :: _ => none
  | _ + 1, tok :: rest => some (.atom tok, rest)
where
  parseListFuel : Nat → List SExpr → List String → Option (SExpr × List String)
    | 0, _, _ => none
    | _ + 1, _, [] => none
    | _ + 1, acc, ")" :: rest => some (.list acc.reverse, rest)
    | fuel + 1, acc, toks =>
        match parseSExprFuel fuel toks with
        | none => none
        | some (elem, rest) => parseListFuel fuel (elem :: acc) rest

def parseSExpr (src : String) : Option SExpr :=
  let toks := tokenize src
  match parseSExprFuel (toks.length * 4 + 16) toks with
  | some (sx, []) => some sx
  | _ => none

-- ---------------------------------------------------------------------------
-- Core Slime AST decoder from SExpr

def parseTy : SExpr → Option Ty
  | .atom "Int" => some .int
  | .atom "Bool" => some .boolean
  | .atom "Unit" => some .unit
  | .atom "Buf" => some .buf
  | .atom "View" => some .view
  | .atom "MView" => some .mview
  | _ => none

def parseEffect : SExpr → Option Effect
  | .atom "Clock" => some .clock
  | .atom "Fs" => some .fs
  | _ => none

def parseParam : SExpr → Option Param
  | .list [.atom "mut", .atom name, ty] =>
      (parseTy ty).map (fun t => { name := name, ty := t, mode := .mut })
  | .list [.atom "take", .atom name, ty] =>
      (parseTy ty).map (fun t => { name := name, ty := t, mode := .take })
  | .list [.atom name, ty] =>
      (parseTy ty).map (fun t => { name := name, ty := t, mode := .read })
  | _ => none

def parseIntAtom (s : String) : Option Int := s.toInt?

def parseExprFuel : Nat → SExpr → Option Expr
  | 0, _ => none
  | _ + 1, .atom "true" => some (.boolLit true)
  | _ + 1, .atom "false" => some (.boolLit false)
  | _ + 1, .atom s =>
      match parseIntAtom s with
      | some n => some (.intLit n)
      | none => some (.var s)
  | _ + 1, .list [.atom "buf"] => some .bufNew
  | _ + 1, .list [.atom "clock"] => some .clock
  | fuel + 1, .list (.atom "do" :: es) =>
      (parseExprList fuel es).map Expr.doE
  | fuel + 1, .list [.atom "let", .atom "mut", .atom x, init, body] => do
      let i ← parseExprFuel fuel init
      let b ← parseExprFuel fuel body
      pure (.letE x true i b)
  | fuel + 1, .list [.atom "let", .atom x, init, body] => do
      let i ← parseExprFuel fuel init
      let b ← parseExprFuel fuel body
      pure (.letE x false i b)
  | fuel + 1, .list [.atom "if", c, t, e] => do
      let ce ← parseExprFuel fuel c
      let te ← parseExprFuel fuel t
      let ee ← parseExprFuel fuel e
      pure (.ifE ce te ee)
  | fuel + 1, .list [.atom "assert", c] =>
      (parseExprFuel fuel c).map Expr.assertE
  | fuel + 1, .list (.atom "tasks" :: .list [.atom "max", .atom nStr] :: spawns) => do
      let lim ← parseIntAtom nStr
      let sps ← parseSpawns fuel spawns
      pure (.tasks (some lim) sps)
  | fuel + 1, .list (.atom "tasks" :: spawns) =>
      (parseSpawns fuel spawns).map (Expr.tasks none)
  | fuel + 1, .list [.atom op, l, r] =>
      let bop : Option BinOp := match op with
        | "add" => some .add | "sub" => some .sub | "mul" => some .mul
        | "div" => some .div | "eq" => some .eq | "lt" => some .lt
        | "le" => some .le | _ => none
      match bop with
      | some b => do
          let le ← parseExprFuel fuel l
          let re ← parseExprFuel fuel r
          pure (.bin b le re)
      | none =>
          match op with
          | "get" => do
              let te ← parseExprFuel fuel l
              let ie ← parseExprFuel fuel r
              pure (.get te ie)
          | "push!" => do
              let te ← parseExprFuel fuel l
              let ve ← parseExprFuel fuel r
              pure (.push te ve)
          | "call" =>
              match l with
              | .atom fname => (parseExprFuel fuel r).map (fun a => .call fname [a])
              | _ => none
          | _ => none
  | fuel + 1, .list [.atom "len", t] => (parseExprFuel fuel t).map Expr.len
  | fuel + 1, .list [.atom "clear!", t] => (parseExprFuel fuel t).map Expr.clear
  | fuel + 1, .list [.atom "view", t] => (parseExprFuel fuel t).map Expr.view
  | fuel + 1, .list [.atom "mview", t] => (parseExprFuel fuel t).map Expr.mview
  | fuel + 1, .list [.atom "move", t] => (parseExprFuel fuel t).map Expr.move
  | fuel + 1, .list [.atom "set!", t, i, v] => do
      let te ← parseExprFuel fuel t
      let ie ← parseExprFuel fuel i
      let ve ← parseExprFuel fuel v
      pure (.set te ie ve)
  | fuel + 1, .list (.atom "call" :: .atom fname :: args) =>
      (parseExprList fuel args).map (Expr.call fname)
  | _, _ => none
where
  parseExprList : Nat → List SExpr → Option (List Expr)
    | _, [] => some []
    | 0, _ => none
    | fuel + 1, x :: xs => do
        let e ← parseExprFuel fuel x
        let es ← parseExprList fuel xs
        pure (e :: es)
  parseSpawns : Nat → List SExpr → Option (List Expr)
    | _, [] => some []
    | 0, _ => none
    | fuel + 1, .list [.atom "spawn", body] :: xs => do
        let e ← parseExprFuel fuel body
        let es ← parseSpawns fuel xs
        pure (e :: es)
    | _, _ => none

def parseClauses : List SExpr → Option (Option String × Option (List Effect) × SExpr)
  | [body] => some (none, none, body)
  | [.list [.atom "from", .atom p], body] => some (some p, none, body)
  | [.list (.atom "uses" :: effs), body] => do
      let es ← effs.mapM parseEffect
      pure (none, some es, body)
  | [.list [.atom "from", .atom p], .list (.atom "uses" :: effs), body] => do
      let es ← effs.mapM parseEffect
      pure (some p, some es, body)
  | [.list (.atom "uses" :: effs), .list [.atom "from", .atom p], body] => do
      let es ← effs.mapM parseEffect
      pure (some p, some es, body)
  | _ => none

def parseFunc (fuel : Nat) : SExpr → Option Func
  | .list (.atom "pub" :: .atom "fn" :: .atom name :: .list params :: .atom "->" :: ret :: rest) => do
      let ps ← params.mapM parseParam
      let rt ← parseTy ret
      let (fromP, uses, bodySx) ← parseClauses rest
      let body ← parseExprFuel fuel bodySx
      pure { name := name, params := ps, ret := rt, body := body,
             uses := uses, isPublic := true, fromParam := fromP }
  | .list (.atom "fn" :: .atom name :: .list params :: .atom "->" :: ret :: rest) => do
      let ps ← params.mapM parseParam
      let rt ← parseTy ret
      let (fromP, uses, bodySx) ← parseClauses rest
      let body ← parseExprFuel fuel bodySx
      pure { name := name, params := ps, ret := rt, body := body,
             uses := uses, isPublic := false, fromParam := fromP }
  | _ => none

def parseCoreProgram (src : String) : Option CoreSlimeCheck.Program := do
  let toks := tokenize src
  let fuel := toks.length * 4 + 16
  match ← parseSExprFuel fuel toks with
  | (.list (.atom "program" :: funcs), []) =>
      let fs ← funcs.mapM (parseFunc fuel)
      pure { funcs := fs }
  | _ => none

-- ---------------------------------------------------------------------------
-- Compact text protocol for proved `Safety.Stmt` programs (`stmt-batch`)
-- Format per line: <id>\t<paramRegions>\t<stmt>;<stmt>;...

def parseNat? (s : String) : Option Nat := s.toNat?

def parseBool? : String → Option Bool
  | "0" | "false" => some false
  | "1" | "true" => some true
  | _ => none

def parsePath (s : String) : Option (List StaticProj) :=
  if s == "-" || s == "" then some []
  else
    (s.splitOn ".").mapM (fun part =>
      if part.startsWith "f" then (part.drop 1 |>.toNat?).map StaticProj.field
      else if part.startsWith "e" then (part.drop 1 |>.toNat?).map StaticProj.element
      else if part.startsWith "d" then (part.drop 1 |>.toNat?).map StaticProj.downcast
      else none)

def parseOptRange (s : String) : Option (Option BorrowRange) :=
  if s == "-" || s == "" then some none
  else
    match s.splitOn ".." with
    | [a, b] => do
        let st ← if a == "" then pure none else (a.toNat?).map (fun n => some (.const n))
        let sp ← if b == "" then pure none else (b.toNat?).map (fun n => some (.const n))
        pure (some { start := st, stop := sp })
    | _ => none

def parseOptCols (s : String) : Option (Option (List Nat)) :=
  if s == "-" || s == "" then some none
  else (s.splitOn ",").mapM parseNat? |>.map some

def parseStmt (s : String) : Option Stmt :=
  match s.trimAscii.toString.splitOn " " with
  | [""] => none
  | ["alloc", v, r, lin] => do
      pure (.alloc (← parseNat? v) (← parseNat? r) (← parseBool? lin))
  | ["move", src, dst] => do
      pure (.move (← parseNat? src) (← parseNat? dst))
  | ["drop", v] => do pure (.drop (← parseNat? v))
  | ["consume", v] => do pure (.consumeLinear (← parseNat? v))
  | ["borrow", dst, owner, path, isMut, rng, cols] => do
      pure (.borrow (← parseNat? dst) (← parseNat? owner) (← parsePath path)
        (← parseBool? isMut) (← parseOptRange rng) (← parseOptCols cols))
  | ["reborrow", dst, src, isMut, rng] => do
      pure (.borrowFromView (← parseNat? dst) (← parseNat? src)
        (← parseBool? isMut) (← parseOptRange rng))
  | ["reassign", dst, owner, path, isMut] => do
      pure (.reassignView (← parseNat? dst) (← parseNat? owner)
        (← parsePath path) (← parseBool? isMut))
  | ["read", v] => do pure (.readVar (← parseNat? v))
  | ["write", v, path] => do pure (.writeOwner (← parseNat? v) (← parsePath path))
  | ["writeView", v] => do pure (.writeView (← parseNat? v))
  | ["writeOut", slot, src] => do
      let localSlot ←
        if slot == "-" then pure none
        else (parseNat? slot).map some
      pure (.writeDerefOut localSlot (← parseNat? src))
  | ["store", cont, vw] => do pure (.storeView (← parseNat? cont) (← parseNat? vw))
  | ["load", dst, cont] => do pure (.loadView (← parseNat? dst) (← parseNat? cont))
  | ["tableRemove", t] => do pure (.tableRemove (← parseNat? t))
  | ["columnsPop", c, d] => do pure (.columnsPop (← parseNat? c) (← parseNat? d))
  | ["mkClosure", d, cap, isMut, isOnce] => do
      pure (.makeClosure (← parseNat? d) (← parseNat? cap) (← parseBool? isMut) (← parseBool? isOnce))
  | ["callClosure", f] => do pure (.callClosure (← parseNat? f))
  | _ => none

def parseStmtList (s : String) : Option (List Stmt) :=
  let parts := (s.splitOn ";").filter (fun p => !p.trimAscii.toString.isEmpty)
  parts.mapM parseStmt

def formatCodes (codes : List DiagCode) : String :=
  String.intercalate "," (codes.map DiagCode.toString)

def runSelfTest : IO UInt32 := do
  let checks : List (String × Bool) := [
    ("mview_overlap_rejected", (checkCoreProgram progMviewOverlap).contains .C0202),
    ("read_owner_mview_rejected", (checkCoreProgram progReadOwnerDuringMview).contains .C0202),
    ("task_mutate_outer_rejected", (checkCoreProgram progTaskMutateOuter).contains .C0401),
    ("tasks_outer_helper_accepted", (checkCoreProgram progTasksOuterHelper).isEmpty),
    ("storeView_mutate_rejected",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .alloc 1 1 false, .borrow 2 0 [] false none none,
         .storeView 1 2, .drop 2, .writeOwner 0 []]).isNone),
    ("storeView_move_mutate_rejected",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .alloc 1 1 false, .borrow 2 0 [] false none none,
         .storeView 1 2, .drop 2, .move 1 3, .writeOwner 0 []]).isNone),
    ("disjoint_mut_subslice_accepted",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false,
         .borrow 1 0 [] true (some { start := some (.const 0), stop := some (.const 2) }) none,
         .borrow 2 0 [] true (some { start := some (.const 2), stop := some (.const 4) }) none,
         .writeView 1, .writeView 2]).isSome),
    ("overlap_mut_subslice_rejected",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false,
         .borrow 1 0 [] true (some { start := some (.const 0), stop := some (.const 3) }) none,
         .borrow 2 0 [] true (some { start := some (.const 2), stop := some (.const 5) }) none]).isNone),
    ("sibling_field_write_accepted",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .borrow 1 0 [.field 0] false none none,
         .writeOwner 0 [.field 1], .readVar 1]).isSome),
    ("disjoint_cols_accepted",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .borrow 1 0 [] true none (some [0]),
         .borrow 2 0 [] true none (some [1]), .writeView 1, .readVar 2]).isSome),
    ("deref_out_escape_rejected",
      (checkProgram (initCheck 1)
        [.alloc 0 1 false, .borrow 1 0 [] false none none, .writeDerefOut none 1]).isNone),
    ("deref_out_local_slot_loan_propagated",
      (checkProgram (initCheck 1)
        [.alloc 0 1 false, .alloc 2 2 false, .borrow 1 0 [] false none none,
         .writeDerefOut (some 2) 1, .drop 1, .writeOwner 0 []]).isNone),
    ("linear_scope_exit_high_var",
      match checkProgram (initCheck 0) [.alloc 32 0 true] with
      | some cs => !checkScopeExit cs [32]
      | none => false),
    ("call_two_mut_same_buf_rejected",
      (checkCoreProgram { funcs := [
        { name := "two",
          params := [{ name := "a", ty := .buf, mode := .mut }, { name := "b", ty := .buf, mode := .mut }],
          ret := .int, uses := none, isPublic := false, fromParam := none,
          body := .doE [.push (.var "a") (.intLit 1), .push (.var "b") (.intLit 2), .intLit 0] },
        { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
          body := .letE "v" true .bufNew (.call "two" [.var "v", .var "v"]) }
      ] }).contains .C0202),
    ("shadowed_from_escape_rejected",
      (checkCoreProgram { funcs := [
        { name := "f", params := [{ name := "v", ty := .buf, mode := .read }],
          ret := .view, uses := none, isPublic := false, fromParam := some "v",
          body := .letE "v" false .bufNew (.view (.var "v")) },
        { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
          body := .letE "a" false .bufNew (.letE "w" false (.call "f" [.var "a"]) (.len (.var "w"))) }
      ] }).contains .C0203),
    ("table_remove_live_view_rejected",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .borrow 1 0 [] false none none, .tableRemove 0]).isNone),
    ("linear_drop_rejected",
      (checkProgram (initCheck 0) [.alloc 0 0 true, .drop 0]).isNone),
    ("linear_consume_accepted",
      (checkProgram (initCheck 0) [.alloc 0 0 true, .consumeLinear 0]).isSome),
    ("fnOnce_double_call_rejected",
      (checkProgram (initCheck 0)
        [.alloc 0 0 false, .makeClosure 1 0 false true, .callClosure 1, .callClosure 1]).isNone),
    ("chan_send_option_view_rejected",
      !Concurrency.checkChanSend (.option .sharedView))
  ]
  let mut failed := 0
  for (name, ok) in checks do
    if !ok then
      IO.eprintln s!"FAIL: {name}"
      failed := failed + 1
  if failed == 0 then
    IO.println s!"PASS: {checks.length}/{checks.length} extracted Lean checker self-tests"
    pure 0
  else
    pure 1

def processCoreBatch (stdin : IO.FS.Stream) : IO UInt32 := do
  let data ← stdin.readToEnd
  let lines := data.splitOn "\n"
  let mut out : Array String := #[]
  for line in lines do
    if line.isEmpty then continue
    match line.splitOn "\t" with
    | [id, src] =>
        match parseCoreProgram src with
        | none => out := out.push s!"{id}\tPARSE_ERROR"
        | some prog =>
            let errs := checkCoreProgram prog
            if errs.isEmpty then
              out := out.push s!"{id}\tOK"
            else
              out := out.push s!"{id}\tREJECT\t{formatCodes errs}"
    | _ => pure ()
  IO.println (String.intercalate "\n" out.toList)
  pure 0

def stmtVars : Stmt → List Var
  | .alloc v _ _ => [v]
  | .move src dst => [src, dst]
  | .drop v => [v]
  | .consumeLinear v => [v]
  | .borrow dst owner _ _ _ _ => [dst, owner]
  | .borrowFromView dst src _ _ => [dst, src]
  | .reassignView dst owner _ _ => [dst, owner]
  | .readVar v => [v]
  | .writeOwner v _ => [v]
  | .writeView v => [v]
  | .writeDerefOut none src => [src]
  | .writeDerefOut (some slot) src => [slot, src]
  | .storeView c v => [c, v]
  | .loadView dst c => [dst, c]
  | .tableRemove t => [t]
  | .columnsPop c d => [c, d]
  | .makeClosure d cap _ _ => [d, cap]
  | .callClosure f => [f]

def processStmtBatch (stdin : IO.FS.Stream) : IO UInt32 := do
  let data ← stdin.readToEnd
  let lines := data.splitOn "\n"
  let mut out : Array String := #[]
  for line in lines do
    if line.isEmpty then continue
    match line.splitOn "\t" with
    | [id, prStr, body] =>
        match parseNat? prStr, parseStmtList body with
        | some pr, some stmts =>
            match checkProgram (initCheck pr) stmts with
            | some cs =>
                -- Check scope-exit linearity over ALL variable IDs referenced in `stmts` (no fixed cap).
                let allVars := stmts.flatMap stmtVars
                if checkScopeExit cs allVars then
                  out := out.push s!"{id}\tOK"
                else
                  out := out.push s!"{id}\tREJECT\tLINEAR_UNCONSUMED"
            | none => out := out.push s!"{id}\tREJECT\tOWNERSHIP"
        | _, _ => out := out.push s!"{id}\tPARSE_ERROR"
    | _ => pure ()
  IO.println (String.intercalate "\n" out.toList)
  pure 0

def main (args : List String) : IO UInt32 := do
  match args with
  | ["self-test"] => runSelfTest
  | ["core", path] =>
      let src ← IO.FS.readFile path
      match parseCoreProgram src with
      | none =>
          IO.eprintln s!"PARSE_ERROR: {path}"
          pure 2
      | some prog =>
          let errs := checkCoreProgram prog
          if errs.isEmpty then
            IO.println "OK"
            pure 0
          else
            IO.println s!"REJECT\t{formatCodes errs}"
            pure 1
  | ["core-batch"] => processCoreBatch (← IO.getStdin)
  | ["stmt-batch"] => processStmtBatch (← IO.getStdin)
  | _ =>
      IO.eprintln "usage: slime-ownership-checker (self-test | core <file> | core-batch | stmt-batch)"
      pure 2
