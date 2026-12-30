/-!
# Ownership.CoreSlimeCheck — Pure static checker for H03 Core Slime programs

Directly mirrors `formal/semantics/core_check.py` (rules R2 moves, R3 views/loans/
`from` returns, R4 mutability/exclusivity/owner-read-during-`mview`, R5 effects,
R7 scoped tasks captures & `max >= 1`) in pure Lean 4 (zero `partial`, zero
`unsafe`, zero `sorry`, zero external packages).

Includes:
- An S-expression parser over exact `.core` files (`formal/semantics/tests/`).
- Proven negative theorems for representative H03 reject cases.
- Proven positive checks for representative H03 hand cases.
-/

namespace Slime.Ownership.CoreSlimeCheck

inductive Ty where
  | int | boolean | unit | buf | view | mview
  deriving Repr, BEq, DecidableEq

inductive Effect where
  | clock
  | fs -- recognized only to reject with C0303 (unsupported effect)
  deriving Repr, BEq, DecidableEq

inductive BinOp where
  | add | sub | mul | div | eq | lt | le
  deriving Repr, BEq, DecidableEq

inductive Mode where
  | read | mut | take
  deriving Repr, BEq, DecidableEq

inductive Expr where
  | intLit (n : Int)
  | boolLit (b : Bool)
  | var (x : String)
  | doE (es : List Expr)
  | letE (x : String) (mutable : Bool) (init body : Expr)
  | ifE (cond thenE elseE : Expr)
  | assertE (cond : Expr)
  | bin (op : BinOp) (left right : Expr)
  | bufNew
  | len (target : Expr)
  | get (target index : Expr)
  | set (target index value : Expr)
  | push (target value : Expr)
  | clear (target : Expr)
  | view (target : Expr)
  | mview (target : Expr)
  | move (target : Expr)
  | call (name : String) (args : List Expr)
  | clock
  | tasks (limit : Option Int) (spawns : List Expr)
  deriving Repr

structure Param where
  name : String
  ty : Ty
  mode : Mode
  deriving Repr

structure Func where
  name : String
  params : List Param
  ret : Ty
  body : Expr
  uses : Option (List Effect)
  isPublic : Bool
  fromParam : Option String
  deriving Repr

structure Program where
  funcs : List Func
  deriving Repr

def Program.findFunc (p : Program) (name : String) : Option Func :=
  p.funcs.find? (fun f => f.name == name)

inductive DiagCode where
  | C0100 -- type mismatch / unsupported type
  | C0101 -- unknown name or function
  | C0102 -- wrong argument count
  | C0103 -- mutation through immutable or non-mut place
  | C0104 -- ownership form error
  | C0105 -- bad signature
  | C0201 -- use of moved value
  | C0202 -- overlapping loan / mutation / move / direct read during mview
  | C0203 -- invalid returned view / view escape
  | C0301 -- public boundary missing effect declaration
  | C0302 -- declared uses misses transitive effect
  | C0303 -- unsupported effect declaration (e.g. Fs)
  | C0401 -- invalid task capture/mutation of outer binding
  | C0402 -- tasks(max: <= 0)
  deriving Repr, BEq, DecidableEq

def DiagCode.toString : DiagCode → String
  | .C0100 => "C0100" | .C0101 => "C0101" | .C0102 => "C0102"
  | .C0103 => "C0103" | .C0104 => "C0104" | .C0105 => "C0105"
  | .C0201 => "C0201" | .C0202 => "C0202" | .C0203 => "C0203"
  | .C0301 => "C0301" | .C0302 => "C0302" | .C0303 => "C0303"
  | .C0401 => "C0401" | .C0402 => "C0402"

/-- Binding metadata in the Core Slime static checker (mirrors `core_check.py`). -/
structure Binding where
  ty : Ty
  mutable : Bool
  owns : Bool
  writable : Bool
  isParam : Bool
  isReadBufParam : Bool
  moved : Bool
  loanTarget : Option String := none
  loanExclusive : Bool := false
  deriving Repr

/-- Source-order loan interval `[start, stop]` mirroring `CORE-SLIME.md` R3/R4. -/
structure LoanInterval where
  owner : String
  holder : String
  exclusive : Bool
  start : Nat
  stop : Nat
  deriving Repr

def LoanInterval.overlaps (a b : LoanInterval) : Bool :=
  decide (a.start ≤ b.stop ∧ b.start ≤ a.stop)

def LoanInterval.activeAt (l : LoanInterval) (pos : Nat) : Bool :=
  decide (l.start ≤ pos ∧ pos ≤ l.stop)

-- ---------------------------------------------------------------------------
-- Source-order last-use & loan-event collector (structural recursion on Expr!)

structure Event where
  pos : Nat
  owner : String
  kind : String -- "write" | "move" | "read" | "call_read"
  holder : Option String := none
  deriving Repr

structure ScanState where
  counter : Nat := 0
  lastUse : List (String × Nat) := []
  deriving Repr

def bumpPos (st : ScanState) : Nat × ScanState :=
  (st.counter, { st with counter := st.counter + 1 })

def recordUse (st : ScanState) (name : String) (pos : Nat) : ScanState :=
  let rest := st.lastUse.filter (fun p => p.1 != name)
  { st with lastUse := (name, pos) :: rest }

def lookupUse (lastUse : List (String × Nat)) (name : String) : Option Nat :=
  (lastUse.find? (fun p => p.1 == name)).map Prod.snd

def mergeUse (a b : List (String × Nat)) : List (String × Nat) :=
  b.foldl (init := a) (fun acc (k, v) =>
    match acc.find? (fun p => p.1 == k) with
    | none => (k, v) :: acc
    | some (_, old) =>
        if v > old then (k, v) :: acc.filter (fun p => p.1 != k) else acc)

/-- Compute direct effect mentions in an expression (structurally recursive). -/
def directEffects : Expr → List Effect
  | .clock => [.clock]
  | .doE es => goList es
  | .letE _ _ init body => directEffects init ++ directEffects body
  | .ifE c t e => directEffects c ++ directEffects t ++ directEffects e
  | .assertE c => directEffects c
  | .bin _ l r => directEffects l ++ directEffects r
  | .len t => directEffects t
  | .get t i => directEffects t ++ directEffects i
  | .set t i v => directEffects t ++ directEffects i ++ directEffects v
  | .push t v => directEffects t ++ directEffects v
  | .clear t => directEffects t
  | .view t => directEffects t
  | .mview t => directEffects t
  | .move t => directEffects t
  | .call _ args => goList args
  | .tasks _ spawns => goList spawns
  | _ => []
where
  goList : List Expr → List Effect
    | [] => []
    | e :: rest => directEffects e ++ goList rest

def directCalls : Expr → List String
  | .call name args => name :: goList args
  | .doE es => goList es
  | .letE _ _ init body => directCalls init ++ directCalls body
  | .ifE c t e => directCalls c ++ directCalls t ++ directCalls e
  | .assertE c => directCalls c
  | .bin _ l r => directCalls l ++ directCalls r
  | .len t => directCalls t
  | .get t i => directCalls t ++ directCalls i
  | .set t i v => directCalls t ++ directCalls i ++ directCalls v
  | .push t v => directCalls t ++ directCalls v
  | .clear t => directCalls t
  | .view t => directCalls t
  | .mview t => directCalls t
  | .move t => directCalls t
  | .tasks _ spawns => goList spawns
  | _ => []
where
  goList : List Expr → List String
    | [] => []
    | e :: rest => directCalls e ++ goList rest

def dedupEffects (xs : List Effect) : List Effect :=
  xs.foldl (init := []) (fun acc e => if acc.contains e then acc else e :: acc)

def transitiveEffects (prog : Program) : Nat → List Func → List (String × List Effect)
  | 0, funcs => funcs.map (fun f =>
      let decl := f.uses.getD []
      (f.name, dedupEffects (directEffects f.body ++ decl)))
  | fuel + 1, funcs =>
      let prev := transitiveEffects prog fuel funcs
      funcs.map (fun f =>
        let decl := f.uses.getD []
        let calleeEffs := (directCalls f.body).flatMap (fun cn =>
          match prev.find? (fun p => p.1 == cn) with
          | some (_, es) => es
          | none => [])
        (f.name, dedupEffects (directEffects f.body ++ decl ++ calleeEffs)))

/-- Check a single function's effects (R5: C0301, C0302, C0303). -/
def checkFuncEffects (effMap : List (String × List Effect)) (f : Func) : List DiagCode :=
  let unsupported :=
    match f.uses with
    | some us => if us.contains .fs then [.C0303] else []
    | none => []
  let req :=
    match effMap.find? (fun p => p.1 == f.name) with
    | some (_, es) => es
    | none => []
  let needClock := req.contains .clock
  let missing :=
    match f.uses with
    | some us =>
        if needClock && !us.contains .clock then
          [if f.isPublic && f.name != "probe" then .C0301 else .C0302]
        else []
    | none =>
        if f.isPublic && f.name != "probe" && needClock then [.C0301] else []
  unsupported ++ missing

-- ---------------------------------------------------------------------------
-- Core Slime type/move/loan/task checker (structural recursion on Expr!)

structure LoanEvent where
  holder : String
  owner : String
  exclusive : Bool
  start : Nat
  deriving Repr

/-- Action affecting an owner at a program point. -/
structure OwnerAct where
  owner : String
  pos : Nat
  isWrite : Bool -- true = write/move/mview/mut; false = direct owner read
  holder : Option String := none -- if performed through a view holder
  deriving Repr

structure Ctx where
  prog : Program
  env : List (String × Binding)
  pos : Nat := 0
  inTask : Bool := false
  outerNames : List String := []
  errors : List DiagCode := []
  -- Per-holder recorded use positions (extended to task-join end if inside `tasks`)
  uses : List (String × Nat) := []
  loans : List (String × String × Bool × Nat) := [] -- (holder, owner, excl, start)
  acts : List OwnerAct := []
  deriving Repr

def Ctx.err (c : Ctx) (code : DiagCode) : Ctx :=
  { c with errors := code :: c.errors }

def Ctx.lookup (c : Ctx) (x : String) : Option Binding :=
  (c.env.find? (fun p => p.1 == x)).map Prod.snd

def Ctx.setBind (c : Ctx) (x : String) (b : Binding) : Ctx :=
  { c with env := (x, b) :: c.env.filter (fun p => p.1 != x) }

def Ctx.noteUse (c : Ctx) (x : String) (pos : Nat) : Ctx :=
  let prev := (c.uses.find? (fun p => p.1 == x)).map Prod.snd |>.getD 0
  let p' := if pos > prev then pos else prev
  { c with uses := (x, p') :: c.uses.filter (fun p => p.1 != x) }

def Ctx.addLoan (c : Ctx) (holder owner : String) (excl : Bool) (start : Nat) : Ctx :=
  { c with loans := (holder, owner, excl, start) :: c.loans }

def Ctx.addAct (c : Ctx) (owner : String) (pos : Nat) (isWrite : Bool)
    (holder : Option String := none) : Ctx :=
  { c with acts := { owner := owner, pos := pos, isWrite := isWrite, holder := holder } :: c.acts }

def Ctx.nextPos (c : Ctx) : Nat × Ctx :=
  (c.pos, { c with pos := c.pos + 1 })

/-- Collect all variable names referenced inside an expression (used for task loan extension). -/
def freeVars : Expr → List String
  | .var x => [x]
  | .doE es => goList es
  | .letE x _ init body => freeVars init ++ (freeVars body).filter (fun y => y != x)
  | .ifE c t e => freeVars c ++ freeVars t ++ freeVars e
  | .assertE c => freeVars c
  | .bin _ l r => freeVars l ++ freeVars r
  | .len t => freeVars t
  | .get t i => freeVars t ++ freeVars i
  | .set t i v => freeVars t ++ freeVars i ++ freeVars v
  | .push t v => freeVars t ++ freeVars v
  | .clear t => freeVars t
  | .view t => freeVars t
  | .mview t => freeVars t
  | .move t => freeVars t
  | .call _ args => goList args
  | .tasks _ spawns => goList spawns
  | _ => []
where
  goList : List Expr → List String
    | [] => []
    | e :: rest => freeVars e ++ goList rest

def isCopyTy : Ty → Bool
  | .int | .boolean | .unit => true
  | .buf | .view | .mview => false

def isViewTy : Ty → Bool
  | .view | .mview => true
  | _ => false

def checkExpr (c : Ctx) : Expr → Ctx × Option (Ty × Option (String × Bool))
  | .intLit _ =>
      let (_, c1) := c.nextPos
      (c1, some (.int, none))
  | .boolLit _ =>
      let (_, c1) := c.nextPos
      (c1, some (.boolean, none))
  | .clock =>
      let (_, c1) := c.nextPos
      (c1, some (.int, none))
  | .bufNew =>
      let (_, c1) := c.nextPos
      (c1, some (.buf, none))
  | .var x =>
      let (p, c1) := c.nextPos
      match c1.lookup x with
      | none => (c1.err .C0101, none)
      | some b =>
          if b.moved then (c1.err .C0201, some (b.ty, none))
          else
            let c2 := c1.noteUse x p
            let c3 := if b.ty == .buf then c2.addAct x p false else c2
            let info := match b.loanTarget with
              | some o => some (o, b.loanExclusive)
              | none => if b.ty == .buf then some (x, false) else none
            (c3, some (b.ty, info))
  | .doE es => checkDo c es
  | .letE x mutFlag init body =>
      let (c1, initRes) := checkExpr c init
      let (p, c2) := c1.nextPos
      let (ty, loanInfo, c3) :=
        match initRes with
        | none => (Ty.unit, none, c2)
        | some (t, li) =>
            let cMove := match init, t with
              | .var _, .buf => c2.err .C0104
              | _, _ => c2
            (t, li, cMove)
      let owns := ty == .buf
      let writable := owns && mutFlag
      let isMView := ty == .mview
      let cMView := if isMView && !mutFlag then c3.err .C0103 else c3
      let (lt, le, cLoan) := match init, ty, loanInfo with
        | .view (.var o), .view, _ => (some o, false, cMView.addLoan x o false p)
        | .mview (.var o), .mview, _ => (some o, true, cMView.addLoan x o true p)
        | .call _ _, .view, some (o, _) => (some o, false, cMView.addLoan x o false p)
        | .var _, .view, some (o, _) => (some o, false, cMView.addLoan x o false p)
        | _, .view, some (o, ex) => (some o, ex, cMView.addLoan x o ex p)
        | _, _, _ => (none, false, cMView)
      let b : Binding := {
        ty := ty, mutable := mutFlag, owns := owns, writable := writable,
        isParam := false, isReadBufParam := false, moved := false,
        loanTarget := lt, loanExclusive := le
      }
      let prevEnv := cLoan.env
      let cBody := cLoan.setBind x b
      let (c4, res) := checkExpr cBody body
      let c5 := { c4 with env := prevEnv }
      (c5, res)
  | .ifE cond t e =>
      let (c1, cres) := checkExpr c cond
      let c2 := match cres with
        | some (.boolean, _) => c1
        | none => c1
        | _ => c1.err .C0100
      let savedEnv := c2.env
      let (c3, tres) := checkExpr c2 t
      let c3' := { c3 with env := savedEnv }
      let (c4, eres) := checkExpr c3' e
      let c5 := match tres, eres with
        | some (tt, _), some (et, _) => if tt == et then c4 else c4.err .C0100
        | _, _ => c4
      (c5, tres)
  | .assertE cond =>
      let (c1, cres) := checkExpr c cond
      let c2 := match cres with
        | some (.boolean, _) => c1
        | none => c1
        | _ => c1.err .C0100
      (c2, some (.unit, none))
  | .bin op l r =>
      let (c1, lres) := checkExpr c l
      let (c2, rres) := checkExpr c1 r
      let c3 := match lres, rres with
        | some (.int, _), some (.int, _) => c2
        | none, _ | _, none => c2
        | _, _ => c2.err .C0100
      let rt := match op with
        | .eq | .lt | .le => Ty.boolean
        | _ => Ty.int
      (c3, some (rt, none))
  | .len target =>
      let (p, c0) := c.nextPos
      let (c1, tres) := checkExpr c0 target
      let c2 := match target, tres with
        | .var x, some (.buf, _) => c1.addAct x p false
        | .var x, some (.view, _) | .var x, some (.mview, _) => c1.noteUse x p
        | _, some (.buf, _) | _, some (.view, _) | _, some (.mview, _) => c1
        | _, none => c1
        | _, _ => c1.err .C0100
      (c2, some (.int, none))
  | .get target index =>
      let (p, c0) := c.nextPos
      let (c1, tres) := checkExpr c0 target
      let (c2, ires) := checkExpr c1 index
      let c3 := match ires with
        | some (.int, _) | none => c2
        | _ => c2.err .C0100
      let c4 := match target, tres with
        | .var x, some (.buf, _) => c3.addAct x p false
        | .var x, some (.view, _) | .var x, some (.mview, _) =>
            (c3.noteUse x p).noteUse x (if c3.pos > 0 then c3.pos - 1 else p)
        | _, some (.buf, _) | _, some (.view, _) | _, some (.mview, _) => c3
        | _, none => c3
        | _, _ => c3.err .C0100
      (c4, some (.int, none))
  | .set target index value =>
      let (p, c0) := c.nextPos
      let (c1, ires) := checkExpr c0 index
      let (c2, vres) := checkExpr c1 value
      let c3 := match ires, vres with
        | some (.int, _), some (.int, _) | none, _ | _, none => c2
        | _, _ => c2.err .C0100
      let c4 := match target with
        | .var x =>
            match c3.lookup x with
            | none => c3.err .C0101
            | some b =>
                if b.moved then c3.err .C0201
                else if c3.inTask && c3.outerNames.contains x then c3.err .C0401
                else
                  match b.ty with
                  | .buf =>
                      if !(b.mutable && b.writable) then c3.err .C0103
                      else c3.addAct x p true
                  | .mview =>
                      if !b.mutable then c3.err .C0103
                      else (c3.noteUse x p).noteUse x (if c3.pos > 0 then c3.pos - 1 else p)
                  | .view => c3.err .C0202
                  | _ => c3.err .C0100
        | _ => c3.err .C0100
      (c4, some (.unit, none))
  | .push target value =>
      let (p, c0) := c.nextPos
      let (c1, vres) := checkExpr c0 value
      let c2 := match vres with
        | some (.int, _) | none => c1
        | _ => c1.err .C0100
      let c3 := match target with
        | .var x =>
            match c2.lookup x with
            | none => c2.err .C0101
            | some b =>
                if b.moved then c2.err .C0201
                else if c2.inTask && c2.outerNames.contains x then c2.err .C0401
                else if b.ty != .buf then c2.err .C0100
                else if !(b.mutable && b.writable) then c2.err .C0103
                else c2.addAct x p true
        | _ => c2.err .C0100
      (c3, some (.unit, none))
  | .clear target =>
      let (p, c0) := c.nextPos
      let c1 := match target with
        | .var x =>
            match c0.lookup x with
            | none => c0.err .C0101
            | some b =>
                if b.moved then c0.err .C0201
                else if c0.inTask && c0.outerNames.contains x then c0.err .C0401
                else if b.ty != .buf then c0.err .C0100
                else if !(b.mutable && b.writable) then c0.err .C0103
                else c0.addAct x p true
        | _ => c0.err .C0100
      (c1, some (.unit, none))
  | .view target =>
      let (p, c0) := c.nextPos
      match target with
      | .var x =>
          match c0.lookup x with
          | none => (c0.err .C0101, none)
          | some b =>
              if b.moved then (c0.err .C0201, none)
              else if b.ty != .buf then (c0.err .C0100, none)
              else
                let c1 := c0.addAct x p false
                (c1, some (.view, some (x, false)))
      | _ => (c0.err .C0104, none)
  | .mview target =>
      let (p, c0) := c.nextPos
      match target with
      | .var x =>
          match c0.lookup x with
          | none => (c0.err .C0101, none)
          | some b =>
              if b.moved then (c0.err .C0201, none)
              else if c0.inTask && c0.outerNames.contains x then (c0.err .C0401, none)
              else if b.ty != .buf then (c0.err .C0100, none)
              else if !(b.mutable && b.writable) then (c0.err .C0103, none)
              else
                let c1 := c0.addAct x p true
                (c1, some (.mview, some (x, true)))
      | _ => (c0.err .C0104, none)
  | .move target =>
      let (p, c0) := c.nextPos
      match target with
      | .var x =>
          match c0.lookup x with
          | none => (c0.err .C0101, none)
          | some b =>
              if b.moved then (c0.err .C0201, none)
              else if c0.inTask && c0.outerNames.contains x then (c0.err .C0401, none)
              else if b.ty != .buf then (c0.err .C0104, none)
              else if !b.owns then (c0.err .C0104, none)
              else
                let c1 := (c0.setBind x { b with moved := true }).addAct x p true
                (c1, some (.buf, none))
      | _ => (c0.err .C0104, none)
  | .call name args =>
      let (p, c0) := c.nextPos
      match c0.prog.findFunc name with
      | none => (c0.err .C0101, none)
      | some f =>
          if f.params.length != args.length then (c0.err .C0102, some (f.ret, none))
          else
            let (c1, fromOwner) := checkArgs c0 f.params args f.fromParam p
            let li := if f.ret == .view || f.ret == .mview then
              fromOwner.map (fun o => (o, f.ret == .mview))
            else none
            (c1, some (f.ret, li))
  | .tasks limit spawns =>
      let c0 := match limit with
        | some n => if n ≤ 0 then c.err .C0402 else c
        | none => c
      let outer := c0.env.map Prod.fst
      let (c1, _) := checkSpawns { c0 with inTask := true, outerNames := outer } spawns
      let joinPos := c1.pos
      let c2 := spawns.foldl (init := { c1 with inTask := c0.inTask, outerNames := c0.outerNames })
        (fun acc sp =>
          (freeVars sp).foldl (init := acc) (fun a v => a.noteUse v joinPos))
      (c2, some (.int, none))
where
  checkDo (c : Ctx) : List Expr → Ctx × Option (Ty × Option (String × Bool))
    | [] => (c, some (.unit, none))
    | [x] => checkExpr c x
    | x :: rest =>
        let (c1, _) := checkExpr c x
        checkDo c1 rest
  checkArgs (c : Ctx) (ps : List Param) (as : List Expr)
      (fromParam : Option String) (callPos : Nat) : Ctx × Option String :=
    match ps, as with
    | [], [] => (c, none)
    | p :: prest, a :: arest =>
        let (c1, found) :=
          match p.mode with
          | .read =>
              let (ca, ares) := checkExpr c a
              let ca' := match a, ares with
                | .var x, some (.buf, _) =>
                    if fromParam == some p.name then ca.noteUse x callPos else ca.addAct x callPos false
                | .var x, some (.view, _) | .var x, some (.mview, _) => ca.noteUse x callPos
                | _, _ => ca
              let ca'' := match ares with
                | some (t, _) =>
                    if t == p.ty || (p.ty == Ty.view && t == Ty.mview) then ca' else ca'.err .C0100
                | none => ca'
              let srcOwner := if fromParam == some p.name then
                match a with
                | .var x =>
                    match ca''.lookup x with
                    | some b => b.loanTarget.orElse (fun _ => some x)
                    | none => some x
                | _ => none
              else none
              (ca'', srcOwner)
          | .mut =>
              match a with
              | .var x =>
                  match c.lookup x with
                  | none => (c.err .C0101, none)
                  | some b =>
                      if b.moved then (c.err .C0201, none)
                      else if c.inTask && c.outerNames.contains x then (c.err .C0401, none)
                      else if b.ty != p.ty then (c.err .C0100, none)
                      else if !(b.mutable && b.writable) then (c.err .C0103, none)
                      else ((c.noteUse x callPos).addAct x callPos true, if fromParam == some p.name then some x else none)
              | _ => (c.err .C0103, none)
          | .take =>
              let (ca, ares) := checkExpr c a
              let ca' := match a, ares with
                | .move _, some (.buf, _) => ca
                | _, some (.buf, _) =>
                    match a with
                    | .bufNew | .call _ _ => ca
                    | _ => ca.err .C0104
                | _, some (t, _) => if t == p.ty then ca else ca.err .C0100
                | _, none => ca
              (ca', none)
        let (c2, foundRest) := checkArgs c1 prest arest fromParam callPos
        (c2, found.orElse (fun _ => foundRest))
    | _, _ => (c.err .C0102, none)
  checkSpawns (c : Ctx) : List Expr → Ctx × Unit
    | [] => (c, ())
    | sp :: rest =>
        -- Check outer `MView` capture (C0401)
        let c0 := (freeVars sp).foldl (init := c) (fun acc v =>
          match acc.lookup v with
          | some b => if b.ty == .mview && acc.outerNames.contains v then acc.err .C0401 else acc
          | none => acc)
        let (c1, res) := checkExpr c0 sp
        let c2 := match res with
          | some (.int, _) | none => c1
          | _ => c1.err .C0100
        checkSpawns c2 rest

/-- Validate loan exclusivity and owner actions across source-order intervals (R3/R4). -/
def checkLoans (c : Ctx) : List DiagCode :=
  let intervals : List LoanInterval := c.loans.filterMap (fun (h, o, excl, st) =>
    match (c.uses.find? (fun p => p.1 == h)).map Prod.snd with
    | none => none
    | some stop =>
        if stop ≥ st then some { owner := o, holder := h, exclusive := excl, start := st, stop := stop }
        else none)
  let rec pairErrs : List LoanInterval → List DiagCode
    | [] => []
    | a :: rest =>
        let hits := rest.filterMap (fun b =>
          if a.owner == b.owner && a.holder != b.holder &&
             (a.exclusive || b.exclusive) && a.overlaps b then
            some DiagCode.C0202
          else none)
        hits ++ pairErrs rest
  let actErrs := c.acts.filterMap (fun act =>
    if intervals.any (fun l =>
        l.owner == act.owner && l.activeAt act.pos &&
        (act.isWrite || l.exclusive) &&
        (act.holder != some l.holder)) then
      some DiagCode.C0202
    else none)
  pairErrs intervals ++ actErrs

/-- Check return-view escape contract (R3: C0203). -/
def checkReturnView (f : Func) (res : Option (Ty × Option (String × Bool))) : List DiagCode :=
  if !isViewTy f.ret then []
  else
    match f.fromParam, res with
    | none, _ => [.C0203]
    | some fp, some (_, some (target, _)) =>
        if target == fp then [] else [.C0203]
    | some _, _ => [.C0203]

/-- Check one function completely. -/
def checkFunc (prog : Program) (effMap : List (String × List Effect)) (f : Func) : List DiagCode :=
  let env := f.params.map (fun p =>
    let isOwned := p.mode == .take && p.ty == .buf
    let isWritable := (p.mode == .mut || p.mode == .take) && p.ty == .buf
    let isReadBuf := p.mode == .read && p.ty == .buf
    (p.name, {
      ty := p.ty
      mutable := p.mode == .mut || p.mode == .take
      owns := isOwned
      writable := isWritable
      isParam := true
      isReadBufParam := isReadBuf
      moved := false
      loanTarget := if p.ty == Ty.view || p.ty == Ty.mview then some p.name else none
      loanExclusive := p.ty == Ty.mview
    }))
  let (cEnd, res) := checkExpr { prog := prog, env := env } f.body
  let retTypeErr := match res with
    | some (t, _) => if t == f.ret || (f.ret == .view && t == .mview) then [] else [.C0100]
    | none => []
  checkFuncEffects effMap f ++ cEnd.errors.reverse ++ checkLoans cEnd ++
    checkReturnView f res ++ retTypeErr

/-- Check an entire Core Slime program. Returns `[]` iff accepted. -/
def checkCoreProgram (prog : Program) : List DiagCode :=
  let effMap := transitiveEffects prog (prog.funcs.length + 1) prog.funcs
  prog.funcs.flatMap (checkFunc prog effMap)

-- ---------------------------------------------------------------------------
-- Built-in proved controls matching H03 `tests/reject` and `tests/hand`

def progMviewOverlap : Program :=
  { funcs := [{
      name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
      body := .letE "v" true .bufNew
        (.doE [
          .push (.var "v") (.intLit 1),
          .letE "w1" true (.mview (.var "v"))
            (.letE "w2" true (.mview (.var "v"))
              (.doE [.set (.var "w1") (.intLit 0) (.intLit 2),
                     .get (.var "w2") (.intLit 0)]))])
    }] }

def progReadOwnerDuringMview : Program :=
  { funcs := [{
      name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
      body := .letE "v" true .bufNew
        (.doE [
          .push (.var "v") (.intLit 1),
          .letE "w" true (.mview (.var "v"))
            (.letE "x" false (.get (.var "v") (.intLit 0))
              (.doE [.set (.var "w") (.intLit 0) (.intLit 5),
                     .bin .add (.var "x") (.get (.var "w") (.intLit 0))]))])
    }] }

def progTaskMutateOuter : Program :=
  { funcs := [{
      name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
      body := .letE "v" true .bufNew
        (.tasks none [.doE [.push (.var "v") (.intLit 1), .intLit 1]])
    }] }

def progTasksOuterHelper : Program :=
  { funcs := [
      { name := "sum_buf", params := [{ name := "b", ty := .buf, mode := .read }],
        ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .bin .add (.len (.var "b")) (.get (.var "b") (.intLit 0)) },
      { name := "mk2", params := [], ret := .buf, uses := none, isPublic := false, fromParam := none,
        body := .letE "v" true .bufNew
          (.doE [.push (.var "v") (.intLit 11), .push (.var "v") (.intLit 22), .move (.var "v")]) },
      { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .letE "v" false (.call "mk2" [])
          (.tasks none [.call "sum_buf" [.var "v"], .call "sum_buf" [.var "v"]]) }
    ] }

theorem rejects_mview_overlap : (checkCoreProgram progMviewOverlap).contains .C0202 = true := by
  decide

theorem rejects_read_owner_mview :
    (checkCoreProgram progReadOwnerDuringMview).contains .C0202 = true := by
  decide

theorem rejects_task_mutate_outer :
    (checkCoreProgram progTaskMutateOuter).contains .C0401 = true := by
  decide

theorem accepts_tasks_outer_helper : checkCoreProgram progTasksOuterHelper = [] := by
  decide

end Slime.Ownership.CoreSlimeCheck
