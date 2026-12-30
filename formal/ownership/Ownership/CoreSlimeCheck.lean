/-!
# Ownership.CoreSlimeCheck — Pure static checker for H03 Core Slime programs

Faithful, pure Lean 4 implementation of `formal/semantics/core_check.py` (rules
R2 moves, R3 views/loans/`from` returns, R4 mutability/exclusivity/call-borrow
aliasing/owner-read-during-`mview`, R5 effects, R7 scoped task captures &
`max >= 1`) with unique binding IDs (`bid : Nat`), path-insensitive `ifE` move
and loan tracking, exact `expr_max_nid` pre-order spans, and full signature /
ownership-form checks (`C0100`–`C0402`).

Zero `partial`, zero `unsafe`, zero `sorry`, zero external packages.
Note: `CoreSlimeCheck` is checked differentially against H03's `core_check.py`
(not yet linked by a Lean theorem to `formal/semantics/lean/Eval.lean`).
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
  | C0101 -- unknown name or function / missing probe / duplicate fn
  | C0102 -- wrong argument count
  | C0103 -- mutation through immutable or non-mut place
  | C0104 -- ownership form error
  | C0105 -- bad signature
  | C0201 -- use of moved value
  | C0202 -- overlapping loan / mutation / move / direct read during mview / call alias
  | C0203 -- invalid returned view / view escape
  | C0301 -- public boundary missing effect declaration
  | C0302 -- declared uses misses transitive effect
  | C0303 -- unsupported effect declaration (e.g. Fs)
  | C0401 -- invalid task capture/mutation/move of outer binding
  | C0402 -- tasks(max: <= 0)
  deriving Repr, BEq, DecidableEq

def DiagCode.toString : DiagCode → String
  | .C0100 => "C0100" | .C0101 => "C0101" | .C0102 => "C0102"
  | .C0103 => "C0103" | .C0104 => "C0104" | .C0105 => "C0105"
  | .C0201 => "C0201" | .C0202 => "C0202" | .C0203 => "C0203"
  | .C0301 => "C0301" | .C0302 => "C0302" | .C0303 => "C0303"
  | .C0401 => "C0401" | .C0402 => "C0402"

-- ---------------------------------------------------------------------------
-- Effect checking (R5: C0301, C0302, C0303) — matches core_check.py verbatim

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

def checkFuncEffects (effMap : List (String × List Effect)) (f : Func) : List DiagCode :=
  let hasUnsupported :=
    match f.uses with
    | some us => us.contains .fs
    | none => false
  if hasUnsupported then [.C0303]
  else
    let req :=
      match effMap.find? (fun p => p.1 == f.name) with
      | some (_, es) => es
      | none => []
    match f.uses with
    | some us =>
        if req.any (fun e => !us.contains e) then [.C0302] else []
    | none =>
        if f.name != "probe" && f.isPublic && !req.isEmpty then [.C0301] else []

-- ---------------------------------------------------------------------------
-- Unique-bid bindings, loans, events (mirrors core_check.py line-for-line)

structure Binding where
  bid : Nat
  name : String
  ty : Ty
  mutable : Bool
  owned : Bool
  writable : Bool
  depth : Nat
  holderOwnerBid : Option Nat := none
  holderLoanExcl : Bool := false
  deriving Repr

inductive EventKind where
  | mutate
  | mutBorrow
  | sharedBorrow
  | move
  | read
  deriving Repr, BEq, DecidableEq

structure Loan where
  ownerBid : Nat
  holderBid : Nat
  exclusive : Bool
  start : Nat
  deriving Repr

structure Event where
  evId : Nat
  pos : Nat
  kind : EventKind
  ownerBid : Nat
  excludeHolderBid : Option Nat := none
  endPos : Option Nat := none
  deriving Repr

structure Ctx where
  prog : Program
  -- Lexical scope stack (innermost head); each entry maps name -> Binding.
  scopes : List (String × Binding) := []
  nextBid : Nat := 0
  nextPos : Nat := 0
  nextEvId : Nat := 0
  bindings : List Binding := []
  uses : List (Nat × Nat) := []      -- (bid, usePos)
  loans : List Loan := []
  events : List Event := []
  errors : List DiagCode := []
  deriving Repr

def Ctx.err (c : Ctx) (code : DiagCode) : Ctx :=
  { c with errors := code :: c.errors }

def Ctx.lookup (c : Ctx) (x : String) : Option Binding :=
  (c.scopes.find? (fun p => p.1 == x)).map Prod.snd

def Ctx.allocBid (c : Ctx) : Nat × Ctx :=
  (c.nextBid, { c with nextBid := c.nextBid + 1 })

def Ctx.bumpPos (c : Ctx) : Nat × Ctx :=
  (c.nextPos, { c with nextPos := c.nextPos + 1 })

def Ctx.pushBinding (c : Ctx) (b : Binding) : Ctx :=
  { c with scopes := (b.name, b) :: c.scopes, bindings := b :: c.bindings }

def Ctx.noteUse (c : Ctx) (bid pos : Nat) : Ctx :=
  { c with uses := (bid, pos) :: c.uses }

def Ctx.addLoan (c : Ctx) (ownerBid holderBid : Nat) (excl : Bool) (start : Nat) : Ctx :=
  { c with loans := { ownerBid := ownerBid, holderBid := holderBid, exclusive := excl, start := start } :: c.loans }

def Ctx.addEvent (c : Ctx) (pos : Nat) (kind : EventKind) (ownerBid : Nat)
    (excludeHolderBid : Option Nat := none) (endPos : Option Nat := none) : Ctx :=
  { c with
    events := { evId := c.nextEvId, pos := pos, kind := kind, ownerBid := ownerBid,
                excludeHolderBid := excludeHolderBid, endPos := endPos } :: c.events
    nextEvId := c.nextEvId + 1 }

/-- Check if an expression produces a freshly owned or moved `Buf` (core_check.py:312). -/
def producesOwned (prog : Program) : Expr → Bool
  | .move _ => true
  | .bufNew => true
  | .call name _ =>
      match prog.findFunc name with
      | some f => f.ret == .buf
      | none => false
  | .letE _ _ _ body => producesOwned prog body
  | .doE es => goLast es
  | .ifE _ t e => producesOwned prog t && producesOwned prog e
  | _ => false
where
  goLast : List Expr → Bool
    | [] => false
    | [last] => producesOwned prog last
    | _ :: rest => goLast rest

def exprSize : Expr → Nat
  | .doE es => 1 + goList es
  | .letE _ _ init body => 1 + exprSize init + exprSize body
  | .ifE c t e => 1 + exprSize c + exprSize t + exprSize e
  | .assertE c => 1 + exprSize c
  | .bin _ l r => 1 + exprSize l + exprSize r
  | .len t => 1 + exprSize t
  | .get t i => 1 + exprSize t + exprSize i
  | .set t i v => 1 + exprSize t + exprSize i + exprSize v
  | .push t v => 1 + exprSize t + exprSize v
  | .clear t => 1 + exprSize t
  | .view t => 1 + exprSize t
  | .mview t => 1 + exprSize t
  | .move t => 1 + exprSize t
  | .call _ args => 1 + goList args
  | .tasks _ spawns => 1 + goList spawns
  | _ => 1
where
  goList : List Expr → Nat
    | [] => 0
    | e :: rest => exprSize e + goList rest

def isCallRetView (prog : Program) : Expr → Option Func
  | .call name _ =>
      match prog.findFunc name with
      | some f => if f.ret == .view then some f else none
      | none => none
  | _ => none

/-- Compute list of parameter names for a function. -/
def paramIndex (ps : List Param) (name : String) : Option Nat :=
  let rec go (i : Nat) : List Param → Option Nat
    | [] => none
    | p :: rest => if p.name == name then some i else go (i + 1) rest
  go 0 ps

/-- Resolve a `Var` expression to its active `Binding` (without mutating context). -/
def argVarBinding (c : Ctx) : Expr → Option Binding
  | .var x => c.lookup x
  | _ => none

/-- Exact `core_check.py` type/ownership/loan checker over an `Expr`.
    Returns `(updatedCtx, inferredTy, exprStartPos, exprMaxPos, optResolvedVarBid)`.
    Note: `scopes` is restored on leaving `letE`, while `bindings`, `uses`,
    `loans`, `events`, and `errors` accumulate path-insensitively — matching
    `core_check.py` verbatim! -/
private def checkDoHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (depth : Nat) (consuming : Bool) (es : List Expr) (maxAcc : Nat) :
    Ctx × Option Ty × Nat :=
  match es with
  | [] => (c, none, maxAcc)
  | [last] =>
      let (c1, ty, _, m, _) := go c depth consuming false last
      (c1, ty, max maxAcc m)
  | x :: rest =>
      let (c1, ty, _, m, _) := go c depth false false x
      let c2 := match ty with
        | some .buf | some .view | some .mview => c1.err .C0104
        | _ => c1
      checkDoHelper go c2 depth consuming rest (max maxAcc m)

private def checkMutTargetHelper (c : Ctx) (opNid depth : Nat) (target : Expr) :
    Ctx × Option Binding × Nat :=
  match target with
  | .var x =>
      let (tnid, c1) := c.bumpPos
      match c1.lookup x with
      | none => (c1.err .C0101, none, tnid)
      | some b =>
          let c2 := c1.noteUse b.bid tnid
          if b.ty != .buf then (c2.err .C0100, none, tnid)
          else if b.depth < depth then (c2.err .C0401, none, tnid)
          else if !(b.mutable && b.writable) then (c2.err .C0103, none, tnid)
          else (c2, some b, tnid)
  | _ => (c.err .C0104, none, opNid)

private def checkSetHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (setNid depth : Nat) (target index value : Expr) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  match target with
  | .var x =>
      let (tnid, c1) := c.bumpPos
      match c1.lookup x with
      | none => (c1.err .C0101, none, setNid, tnid, none)
      | some b =>
          let c2 := c1.noteUse b.bid tnid
          let (c3, ity, _, im, _) := go c2 depth false false index
          let c4 := match ity with
            | some .int | none => c3
            | _ => c3.err .C0100
          let (c5, vty, _, vm, _) := go c4 depth false false value
          let c6 := match vty with
            | some .int | none => c5
            | _ => c5.err .C0100
          let maxP := max setNid (max tnid (max im vm))
          if b.depth < depth then (c6.err .C0401, none, setNid, maxP, none)
          else
            match b.ty with
            | .buf =>
                if !(b.mutable && b.writable) then (c6.err .C0103, none, setNid, maxP, none)
                else (c6.addEvent setNid .mutate b.bid, some .unit, setNid, maxP, none)
            | .mview =>
                if !b.mutable then (c6.err .C0103, none, setNid, maxP, none)
                else
                  match b.holderOwnerBid with
                  | none => (c6.err .C0104, none, setNid, maxP, none)
                  | some ownerBid =>
                      let c7 := c6.noteUse b.bid maxP
                      let c8 := c7.addEvent setNid .mutate ownerBid (some b.bid)
                      (c8, some .unit, setNid, maxP, none)
            | _ => (c6.err .C0100, some .unit, setNid, maxP, none)
  | _ => (c.err .C0104, none, setNid, setNid, none)

private def checkUnknownArgsHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (depth : Nat) (args : List Expr) (maxAcc : Nat) : Ctx × Nat :=
  match args with
  | [] => (c, maxAcc)
  | a :: rest =>
      let (c1, _, _, m, _) := go c depth false false a
      checkUnknownArgsHelper go c1 depth rest (max maxAcc m)

private def checkArgsHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (depth : Nat) (ps : List Param) (as : List Expr) (maxAcc : Nat)
    (borrows : List (Nat × EventKind × Nat)) (viewUses : List Nat) :
    Ctx × Nat × List (Nat × EventKind × Nat) × List Nat :=
  match ps, as with
  | [], [] => (c, maxAcc, borrows, viewUses)
  | p :: prest, a :: arest =>
      match p.mode with
      | .read =>
          if p.ty == .buf then
            let c0 := match a with | .var _ => c | _ => c.err .C0104
            let (c1, ty, ap, am, ab) := go c0 depth false false a
            let c2 := match ty with | some .buf | none => c1 | _ => c1.err .C0100
            let bs' := match a, ab with
              | .var _, some b => (ap, EventKind.sharedBorrow, b.bid) :: borrows
              | _, _ => borrows
            checkArgsHelper go c2 depth prest arest (max maxAcc am) bs' viewUses
          else
            let (c1, ty, _, am, ab) := go c depth false false a
            let c2 := match ty with
              | some t => if t == p.ty then c1 else c1.err .C0100
              | none => c1
            let c3 := match p.ty, a with
              | .view, .var _ => c2
              | .view, _ => c2.err .C0104
              | _, _ => c2
            let vu' := match p.ty, a, ab with
              | .view, .var _, some b => b.bid :: viewUses
              | _, _, _ => viewUses
            checkArgsHelper go c3 depth prest arest (max maxAcc am) borrows vu'
      | .mut =>
          match a with
          | .var x =>
              let (anid, c0) := c.bumpPos
              match c0.lookup x with
              | none => checkArgsHelper go (c0.err .C0101) depth prest arest (max maxAcc anid) borrows viewUses
              | some b =>
                  let c1 := c0.noteUse b.bid anid
                  let c2 := if b.ty != .buf then c1.err .C0100 else c1
                  let c3 := if b.depth < depth then c2.err .C0401 else c2
                  let c4 := if !(b.mutable && b.writable) then c3.err .C0103 else c3
                  checkArgsHelper go c4 depth prest arest (max maxAcc anid)
                    ((anid, EventKind.mutBorrow, b.bid) :: borrows) viewUses
          | _ => checkArgsHelper go (c.err .C0104) depth prest arest maxAcc borrows viewUses
      | .take =>
          let (c1, ty, _, am, _) := go c depth true false a
          let c2 := match a with
            | .var _ => c1.err .C0104
            | .move _ => c1
            | .call _ _ | .bufNew => c1
            | _ => c1.err .C0104
          let c3 := match ty with
            | some t => if t == .buf then c2 else c2.err .C0100
            | none => c2
          checkArgsHelper go c3 depth prest arest (max maxAcc am) borrows viewUses
  | _, _ => (c.err .C0102, maxAcc, borrows, viewUses)

private def checkCallHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (callNid depth : Nat) (loanInit : Bool) (name : String) (args : List Expr) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  match c.prog.findFunc name with
  | none =>
      let (c1, maxP) := checkUnknownArgsHelper go c depth args callNid
      (c1.err .C0101, none, callNid, maxP, none)
  | some f =>
      if args.length != f.params.length then
        (c.err .C0102, none, callNid, callNid, none)
      else
        let c0 := if f.ret == .view && !loanInit then c.err .C0104 else c
        let (c1, maxP, callBorrows, viewUses) := checkArgsHelper go c0 depth f.params args callNid [] []
        let c2 := callBorrows.foldl (init := c1) (fun acc (pos, kind, obid) =>
          acc.addEvent pos kind obid none (some maxP))
        let c3 := viewUses.foldl (init := c2) (fun acc bid => acc.noteUse bid maxP)
        (c3, some f.ret, callNid, maxP, none)

private def finishGeneralLetHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c1 : Ctx) (letNid depth : Nat) (consuming : Bool)
    (x : String) (mutFlag : Bool) (init body : Expr)
    (savedScopes : List (String × Binding))
    (ty : Option Ty) (im : Nat) (initBind : Option Binding) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  match ty with
  | none => (c1, none, letNid, max letNid im, none)
  | some .buf =>
      if !producesOwned c1.prog init then (c1.err .C0104, none, letNid, max letNid im, none)
      else
        let (nbid, c2) := c1.allocBid
        let nb : Binding := {
          bid := nbid, name := x, ty := .buf, mutable := mutFlag,
          owned := true, writable := mutFlag, depth := depth
        }
        let (c3, bty, _, bm, _) := go (c2.pushBinding nb) depth consuming false body
        ({ c3 with scopes := savedScopes }, bty, letNid, max letNid (max im bm), none)
  | some .int | some .boolean | some .unit =>
      let t := ty.getD .unit
      let (nbid, c2) := c1.allocBid
      let nb : Binding := {
        bid := nbid, name := x, ty := t, mutable := mutFlag,
        owned := false, writable := false, depth := depth
      }
      let (c3, bty, _, bm, _) := go (c2.pushBinding nb) depth consuming false body
      ({ c3 with scopes := savedScopes }, bty, letNid, max letNid (max im bm), none)
  | some .view =>
      match init, initBind with
      | .var _, some src =>
          match src.holderOwnerBid with
          | none => (c1.err .C0104, none, letNid, max letNid im, none)
          | some ownerBid =>
              let (nbid, c2) := c1.allocBid
              let nb : Binding := {
                bid := nbid, name := x, ty := .view, mutable := mutFlag,
                owned := false, writable := false, depth := depth,
                holderOwnerBid := some ownerBid, holderLoanExcl := false
              }
              let c3 := (c2.pushBinding nb).addLoan ownerBid nbid false letNid
              let (c4, bty, _, bm, _) := go c3 depth consuming false body
              ({ c4 with scopes := savedScopes }, bty, letNid, max letNid (max im bm), none)
      | _, _ => (c1.err .C0104, none, letNid, max letNid im, none)
  | some .mview => (c1.err .C0104, none, letNid, max letNid im, none)

private def checkGeneralLetHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (letNid depth : Nat) (consuming : Bool)
    (x : String) (mutFlag : Bool) (init body : Expr)
    (savedScopes : List (String × Binding)) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  let (c1, ty, _, im, initBind) := go c depth true false init
  match init, initBind with
  | .var _, some sb =>
      if sb.ty == .buf then (c1.err .C0104, none, letNid, max letNid im, none)
      else finishGeneralLetHelper go c1 letNid depth consuming x mutFlag init body savedScopes ty im initBind
  | _, _ =>
      finishGeneralLetHelper go c1 letNid depth consuming x mutFlag init body savedScopes ty im initBind

private def checkViewCallLetHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (letNid depth : Nat) (consuming : Bool)
    (x : String) (mutFlag : Bool) (sig : Func) (fname : String) (args : List Expr)
    (body : Expr) (savedScopes : List (String × Binding)) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  match sig.fromParam with
  | none => (c.err .C0203, none, letNid, letNid, none)
  | some fp =>
      match paramIndex sig.params fp with
      | none => (c.err .C0203, none, letNid, letNid, none)
      | some idx =>
          match args[idx]? with
          | some (.var _) =>
              let (callNid, c0) := c.bumpPos
              let (c1, cty, _, cm, _) := checkCallHelper go c0 callNid depth true fname args
              let c2 := match cty with
                | some .view | none => c1
                | _ => c1.err .C0100
              match args[idx]? with
              | some (.var argName) =>
                  match c2.lookup argName with
                  | none => (c2, none, letNid, max letNid cm, none)
                  | some owner =>
                      match owner.ty with
                      | .buf =>
                          let c3 := if owner.depth < depth then c2.err .C0401 else c2
                          let (nbid, c4) := c3.allocBid
                          let nb : Binding := {
                            bid := nbid, name := x, ty := .view, mutable := mutFlag,
                            owned := false, writable := false, depth := depth,
                            holderOwnerBid := some owner.bid, holderLoanExcl := false
                          }
                          let c5 := (c4.pushBinding nb).addLoan owner.bid nbid false letNid
                          let (c6, bty, _, bm, _) := go c5 depth consuming false body
                          ({ c6 with scopes := savedScopes }, bty, letNid, max letNid (max cm bm), none)
                      | .view =>
                          match owner.holderOwnerBid with
                          | none => (c2.err .C0203, none, letNid, max letNid cm, none)
                          | some rootBid =>
                              let (nbid, c3) := c2.allocBid
                              let nb : Binding := {
                                bid := nbid, name := x, ty := .view, mutable := mutFlag,
                                owned := false, writable := false, depth := depth,
                                holderOwnerBid := some rootBid, holderLoanExcl := false
                              }
                              let c4 := (c3.pushBinding nb).addLoan rootBid nbid false letNid
                              let (c5, bty, _, bm, _) := go c4 depth consuming false body
                              ({ c5 with scopes := savedScopes }, bty, letNid, max letNid (max cm bm), none)
                      | _ => (c2.err .C0203, none, letNid, max letNid cm, none)
              | _ => (c2.err .C0203, none, letNid, max letNid cm, none)
          | _ => (c.err .C0203, none, letNid, letNid, none)

private def checkLetHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (letNid depth : Nat) (consuming : Bool)
    (x : String) (mutFlag : Bool) (init body : Expr) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  let savedScopes := c.scopes
  match init with
  | .view target =>
      let (_, c1) := c.bumpPos
      match target with
      | .var o =>
          let (onid, c2) := c1.bumpPos
          match c2.lookup o with
          | none => (c2.err .C0101, none, letNid, onid, none)
          | some b =>
              let c3 := c2.noteUse b.bid onid
              let c4 := if b.ty != .buf then c3.err .C0100 else c3
              let (nbid, c5) := c4.allocBid
              let nb : Binding := {
                bid := nbid, name := x, ty := .view, mutable := mutFlag,
                owned := false, writable := false, depth := depth,
                holderOwnerBid := some b.bid, holderLoanExcl := false
              }
              let c6 := (c5.pushBinding nb).addLoan b.bid nbid false letNid
              let c7 := c6.addEvent letNid .sharedBorrow b.bid
              let (c8, bty, _, bm, _) := go c7 depth consuming false body
              ({ c8 with scopes := savedScopes }, bty, letNid, max letNid (max onid bm), none)
      | _ => (c1.err .C0104, none, letNid, letNid, none)
  | .mview target =>
      let (_, c1) := c.bumpPos
      match target with
      | .var o =>
          let (onid, c2) := c1.bumpPos
          match c2.lookup o with
          | none => (c2.err .C0101, none, letNid, onid, none)
          | some b =>
              let c3 := c2.noteUse b.bid onid
              let c4 := if b.ty != .buf then c3.err .C0100 else c3
              let c5 := if !(b.mutable && b.writable) then c4.err .C0103 else c4
              let c6 := if b.depth < depth then c5.err .C0401 else c5
              let c7 := if !mutFlag then c6.err .C0103 else c6
              let (nbid, c8) := c7.allocBid
              let nb : Binding := {
                bid := nbid, name := x, ty := .mview, mutable := mutFlag,
                owned := false, writable := false, depth := depth,
                holderOwnerBid := some b.bid, holderLoanExcl := true
              }
              let c9 := (c8.pushBinding nb).addLoan b.bid nbid true letNid
              let c10 := c9.addEvent letNid .mutBorrow b.bid (some nbid)
              let (c11, bty, _, bm, _) := go c10 depth consuming false body
              ({ c11 with scopes := savedScopes }, bty, letNid, max letNid (max onid bm), none)
      | _ => (c1.err .C0104, none, letNid, letNid, none)
  | .call fname args =>
      match c.prog.findFunc fname with
      | some sig =>
          if sig.ret == .view then
            checkViewCallLetHelper go c letNid depth consuming x mutFlag sig fname args body savedScopes
          else
            checkGeneralLetHelper go c letNid depth consuming x mutFlag init body savedScopes
      | none => checkGeneralLetHelper go c letNid depth consuming x mutFlag init body savedScopes
  | .move _ =>
      let (c1, ty, _, im, _) := go c depth true false init
      let c2 := match ty with
        | some .buf | none => c1
        | _ => c1.err .C0100
      match ty with
      | some .buf =>
          let (nbid, c3) := c2.allocBid
          let nb : Binding := {
            bid := nbid, name := x, ty := .buf, mutable := mutFlag,
            owned := true, writable := mutFlag, depth := depth
          }
          let (c4, bty, _, bm, _) := go (c3.pushBinding nb) depth consuming false body
          ({ c4 with scopes := savedScopes }, bty, letNid, max letNid (max im bm), none)
      | _ => (c2, none, letNid, max letNid im, none)
  | _ => checkGeneralLetHelper go c letNid depth consuming x mutFlag init body savedScopes

private def checkSpawnsHelper (go : Ctx → Nat → Bool → Bool → Expr → Ctx × Option Ty × Nat × Nat × Option Binding)
    (c : Ctx) (depth : Nat) (spawns : List Expr) (maxAcc : Nat) : Ctx × Nat :=
  match spawns with
  | [] => (c, maxAcc)
  | sp :: rest =>
      let (c1, ty, _, sm, _) := go c (depth + 1) false false sp
      let c2 := match ty with
        | some .int | none => c1
        | _ => c1.err .C0100
      checkSpawnsHelper go c2 depth rest (max maxAcc sm)

def checkExprFuel : Nat → Ctx → Nat → Bool → Bool → Expr →
    Ctx × Option Ty × Nat × Nat × Option Binding
  | 0, c, _, _, _, _ => (c.err .C0100, none, c.nextPos, c.nextPos, none)
  | fuel + 1, c, depth, consuming, loanInit, e =>
    let go := checkExprFuel fuel
    let (nid, c0) := c.bumpPos
    match e with
    | .intLit _ => (c0, some .int, nid, nid, none)
    | .boolLit _ => (c0, some .boolean, nid, nid, none)
    | .clock => (c0, some .int, nid, nid, none)
    | .bufNew => (c0, some .buf, nid, nid, none)
    | .var x =>
        match c0.lookup x with
        | none => (c0.err .C0101, none, nid, nid, none)
        | some b =>
            let c1 := c0.noteUse b.bid nid
            let c2 := if b.depth < depth && b.ty == .mview then c1.err .C0401 else c1
            (c2, some b.ty, nid, nid, some b)
    | .doE es =>
        match es with
        | [] => (c0.err .C0100, none, nid, nid, none)
        | _ =>
            let (c1, lastTy, maxP) := checkDoHelper go c0 depth consuming es nid
            (c1, lastTy, nid, maxP, none)
    | .letE x mutFlag init body => checkLetHelper go c0 nid depth consuming x mutFlag init body
    | .ifE cond t e' =>
        let (c1, cty, _, cm, _) := go c0 depth false false cond
        let c2 := match cty with
          | some .boolean | none => c1
          | _ => c1.err .C0100
        let (c3, tty, _, tm, _) := go c2 depth consuming false t
        let (c4, ety, _, em, _) := go c3 depth consuming false e'
        let maxP := max nid (max cm (max tm em))
        match tty, ety with
        | some tt, some et =>
            if tt != et then (c4.err .C0100, none, nid, maxP, none)
            else (c4, some tt, nid, maxP, none)
        | some tt, none => (c4, some tt, nid, maxP, none)
        | none, ety' => (c4, ety', nid, maxP, none)
    | .assertE cond =>
        let (c1, cty, _, cm, _) := go c0 depth false false cond
        let c2 := match cty with
          | some .boolean | none => c1
          | _ => c1.err .C0100
        (c2, some .unit, nid, max nid cm, none)
    | .bin op l r =>
        let (c1, lty, _, lm, _) := go c0 depth false false l
        let (c2, rty, _, rm, _) := go c1 depth false false r
        let c3 := match lty with
          | some .int | none => c2
          | _ => c2.err .C0100
        let c4 := match rty with
          | some .int | none => c3
          | _ => c3.err .C0100
        let rt := match op with
          | .eq | .lt | .le => Ty.boolean
          | _ => Ty.int
        (c4, some rt, nid, max nid (max lm rm), none)
    | .len target =>
        let (c1, tty, _, tm, tb) := go c0 depth false false target
        let maxP := max nid tm
        let c2 := match tty with
          | some .buf | some .view | some .mview | none => c1
          | _ => c1.err .C0100
        let c3 := match target, tb with
          | .var _, some b =>
              if b.ty == .buf then c2.addEvent nid .read b.bid
              else if b.ty == .mview then c2.noteUse b.bid maxP
              else c2
          | _, _ => c2
        (c3, some .int, nid, maxP, none)
    | .get target index =>
        let (c1, tty, _, tm, tb) := go c0 depth false false target
        let c2 := match tty with
          | some .buf | some .view | some .mview | none => c1
          | _ => c1.err .C0100
        let (c3, ity, _, im, _) := go c2 depth false false index
        let c4 := match ity with
          | some .int | none => c3
          | _ => c3.err .C0100
        let maxP := max nid (max tm im)
        let c5 := match target, tb with
          | .var _, some b =>
              if b.ty == .buf then c4.addEvent nid .read b.bid
              else if b.ty == .mview then c4.noteUse b.bid maxP
              else c4
          | _, _ => c4
        (c5, some .int, nid, maxP, none)
    | .set target index value => checkSetHelper go c0 nid depth target index value
    | .push target value =>
        let (c1, ob, tm) := checkMutTargetHelper c0 nid depth target
        let c2 := match ob with
          | some b => c1.addEvent nid .mutate b.bid
          | none => c1
        let (c3, vty, _, vm, _) := go c2 depth false false value
        let c4 := match vty with
          | some .int | none => c3
          | _ => c3.err .C0100
        (c4, some .unit, nid, max nid (max tm vm), none)
    | .clear target =>
        let (c1, ob, tm) := checkMutTargetHelper c0 nid depth target
        let c2 := match ob with
          | some b => c1.addEvent nid .mutate b.bid
          | none => c1
        (c2, some .unit, nid, max nid tm, none)
    | .view _ => (c0.err .C0104, some .view, nid, nid, none)
    | .mview _ => (c0.err .C0104, some .mview, nid, nid, none)
    | .move target =>
        let c1 := if !consuming then c0.err .C0104 else c0
        match target with
        | .var x =>
            let (tnid, c2) := c1.bumpPos
            match c2.lookup x with
            | none => (c2.err .C0101, none, nid, tnid, none)
            | some b =>
                let c3 := c2.noteUse b.bid tnid
                if b.ty != .buf then (c3.err .C0104, none, nid, tnid, none)
                else if !b.owned then (c3.err .C0104, none, nid, tnid, none)
                else
                  let c4 := if b.depth < depth then c3.err .C0401 else c3
                  let c5 := c4.addEvent tnid .move b.bid
                  (c5, some .buf, nid, tnid, none)
        | _ => (c1.err .C0104, none, nid, nid, none)
    | .call name args => checkCallHelper go c0 nid depth loanInit name args
    | .tasks limit spawns =>
        let c1 := match limit with
          | some n => if n < 1 then c0.err .C0402 else c0
          | none => c0
        let (c2, maxP) := checkSpawnsHelper go c1 depth spawns nid
        (c2, some .int, nid, maxP, none)

def checkExpr (c : Ctx) (depth : Nat) (consuming : Bool) (loanInit : Bool) (e : Expr) :
    Ctx × Option Ty × Nat × Nat × Option Binding :=
  checkExprFuel (exprSize e * 2 + 16) c depth consuming loanInit e

-- ---------------------------------------------------------------------------
-- Post checks (matches core_check.py:818-917 verbatim!)

def postChecks (c : Ctx) : List DiagCode :=
  -- 1. Use after move (strictly later `usePos > movePos` for same `bid`).
  let uamErrs := c.bindings.flatMap (fun b =>
    let moves := c.events.filterMap (fun ev =>
      if ev.kind == .move && ev.ownerBid == b.bid then some ev.pos else none)
    match moves.foldl (init := none) (fun acc p =>
      match acc with | none => some p | some m => some (min m p)) with
    | none => []
    | some firstMove =>
        let lateUses := c.uses.filter (fun (ub, up) => ub == b.bid && firstMove < up)
        if lateUses.isEmpty then [] else [DiagCode.C0201])
  -- 2. Call-borrow conflicts with sibling/nested accesses on the same `bid`.
  let callAliasErrs := c.events.flatMap (fun loan =>
    match loan.endPos with
    | none => []
    | some lend =>
        if c.events.any (fun access =>
          access.evId != loan.evId &&
          access.ownerBid == loan.ownerBid &&
          loan.pos ≤ access.pos && access.pos ≤ lend &&
          (loan.kind == .mutBorrow ||
           access.kind == .mutBorrow || access.kind == .mutate || access.kind == .move))
        then [DiagCode.C0202]
        else [])
  -- 3. Loan exclusivity and move/mutation/read conflicts per owner `bid`.
  let loanErrs := c.bindings.flatMap (fun b =>
    let intervals : List (Nat × Nat × Bool × Nat) :=
      c.loans.filterMap (fun l =>
        if l.ownerBid != b.bid then none
        else
          let maxUse := c.uses.foldl (init := none) (fun acc (ub, up) =>
            if ub == l.holderBid then
              match acc with | none => some up | some m => some (max m up)
            else acc)
          match maxUse with
          | none => none
          | some endP => if endP ≥ l.start then some (l.start, endP, l.exclusive, l.holderBid) else none)
    let rec pairErrs : List (Nat × Nat × Bool × Nat) → List DiagCode
      | [] => []
      | (s1, e1, k1, _) :: rest =>
          let hits := rest.filterMap (fun (s2, e2, k2, _) =>
            if s1 ≤ e2 && s2 ≤ e1 && (k1 || k2) then some DiagCode.C0202 else none)
          hits ++ pairErrs rest
    let evErrs := c.events.flatMap (fun ev =>
      if ev.ownerBid != b.bid then []
      else
        intervals.flatMap (fun (s, endP, excl, holderBid) =>
          let callStartConflict :=
            match ev.endPos with
            | some evEnd => ev.pos < s && s ≤ evEnd && (ev.kind == .mutBorrow || excl)
            | none => false
          let inside := s ≤ ev.pos && ev.pos ≤ endP
          let insideConflict :=
            if !inside then false
            else
              match ev.kind with
              | .mutate => ev.excludeHolderBid != some holderBid
              | .move => true
              | .mutBorrow => ev.excludeHolderBid != some holderBid
              | .sharedBorrow => excl
              | .read => excl
          if callStartConflict || insideConflict then [DiagCode.C0202] else []))
    pairErrs intervals ++ evErrs)
  uamErrs ++ callAliasErrs ++ loanErrs

-- ---------------------------------------------------------------------------
-- Function & program checking (matches core_check.py:225-307, 941-954)

def checkFunc (prog : Program) (effMap : List (String × List Effect)) (f : Func) : List DiagCode :=
  let sigRetErr := if f.ret == .mview then [.C0105] else []
  let sigParamErrs := f.params.flatMap (fun p =>
    match p.mode with
    | .read => if p.ty == .mview || p.ty == .unit then [.C0105] else []
    | .mut | .take => if p.ty != .buf then [.C0105] else [])
  let fromSigErr :=
    if f.ret == .view then
      match f.fromParam with
      | none => [.C0203]
      | some fp =>
          match f.params.find? (fun p => p.name == fp) with
          | none => [.C0203]
          | some p => if p.ty != .buf && p.ty != .view then [.C0203] else []
    else []
  let probeSigErr :=
    if f.name == "probe" then
      (if !f.params.isEmpty then [.C0105] else []) ++
      (if f.ret != .int then [.C0105] else [])
    else []
  -- Bind parameters with unique IDs.
  let cInit := f.params.foldl (init := ({ prog := prog } : Ctx)) (fun acc p =>
    let (bid, acc1) := acc.allocBid
    let owned := p.mode == .take
    let mutable := p.mode == .mut
    let writable := p.mode == .mut && p.ty == .buf
    acc1.pushBinding {
      bid := bid, name := p.name, ty := p.ty,
      mutable := mutable, owned := owned, writable := writable, depth := 0
    })
  let cBody :=
    if f.ret == .view then
      -- Matches core_check.py:265-297: body must be directly `Var` or `View (Var)` of `from` param.
      match f.fromParam.bind (fun fp => f.params.find? (fun p => p.name == fp)) with
      | none => cInit
      | some fp =>
          match f.body with
          | .var x =>
              let (vnid, c1) := cInit.bumpPos
              match c1.lookup x with
              | none => c1.err .C0101
              | some b =>
                  let c2 := c1.noteUse b.bid vnid
                  let c3 := if x != fp.name then c2.err .C0203 else c2
                  if b.ty != .view then c3.err .C0100 else c3
          | .view (.var x) =>
              let (_, c1) := cInit.bumpPos
              let (tnid, c2) := c1.bumpPos
              let c3 := if x != fp.name then c2.err .C0203 else c2
              let c4 := match c3.lookup x with
                | none => c3.err .C0101
                | some b =>
                    let c3' := c3.noteUse b.bid tnid
                    if b.ty != .buf then c3'.err .C0100 else c3'
              if fp.ty != .buf then c4.err .C0203 else c4
          | _ => cInit.err .C0203
    else
      let (c1, ty, _, _, _) := checkExpr cInit 0 (f.ret == .buf) false f.body
      let c2 := match ty with
        | some t => if t == f.ret then c1 else c1.err .C0100
        | none => c1
      if f.ret == .buf && ty == some .buf && !producesOwned prog f.body then
        c2.err .C0104
      else c2
  sigRetErr ++ sigParamErrs ++ fromSigErr ++ probeSigErr ++
    cBody.errors.reverse ++ postChecks cBody ++ checkFuncEffects effMap f

def hasDuplicateName : List String → List Func → Bool
  | _, [] => false
  | seen, f :: rest =>
      if seen.contains f.name then true else hasDuplicateName (f.name :: seen) rest

/-- Check an entire Core Slime program. Returns `[]` iff accepted. -/
def checkCoreProgram (prog : Program) : List DiagCode :=
  let dupErr := if hasDuplicateName [] prog.funcs then [DiagCode.C0101] else []
  if !prog.funcs.any (fun f => f.name == "probe") then
    dupErr ++ [DiagCode.C0101]
  else
    let effMap := transitiveEffects prog (prog.funcs.length + 1) prog.funcs
    dupErr ++ prog.funcs.flatMap (checkFunc prog effMap)

-- ---------------------------------------------------------------------------
-- Built-in proved controls (H03 hand/reject + Round 2 blind adversarial cases)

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

theorem rejects_mview_overlap :
    (checkCoreProgram progMviewOverlap).contains .C0202 = true := by decide

theorem rejects_read_owner_mview :
    (checkCoreProgram progReadOwnerDuringMview).contains .C0202 = true := by decide

theorem rejects_task_mutate_outer :
    (checkCoreProgram progTaskMutateOuter).contains .C0401 = true := by decide

theorem accepts_tasks_outer_helper :
    (checkCoreProgram progTasksOuterHelper).isEmpty = true := by decide

-- Round 2 blind adversarial regressions (c02-reviewer #254)
theorem rejects_call_two_mut_same_buf :
    (checkCoreProgram { funcs := [
      { name := "two",
        params := [{ name := "a", ty := .buf, mode := .mut }, { name := "b", ty := .buf, mode := .mut }],
        ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .doE [.push (.var "a") (.intLit 1), .push (.var "b") (.intLit 2), .intLit 0] },
      { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .letE "v" true .bufNew (.call "two" [.var "v", .var "v"]) }
    ] }).contains .C0202 = true := by decide

theorem rejects_shadowed_from_view_escape :
    (checkCoreProgram { funcs := [
      { name := "f", params := [{ name := "v", ty := .buf, mode := .read }],
        ret := .view, uses := none, isPublic := false, fromParam := some "v",
        body := .letE "v" false .bufNew (.view (.var "v")) },
      { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .letE "a" false .bufNew (.letE "w" false (.call "f" [.var "a"]) (.len (.var "w"))) }
    ] }).contains .C0203 = true := by decide

theorem rejects_if_then_move_use_after :
    (checkCoreProgram { funcs := [
      { name := "consume", params := [{ name := "x", ty := .buf, mode := .take }],
        ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .len (.var "x") },
      { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .letE "v" false .bufNew
          (.doE [.ifE (.boolLit true) (.call "consume" [.move (.var "v")]) (.intLit 0),
                 .len (.var "v")]) }
    ] }).contains .C0201 = true := by decide

theorem accepts_shadowed_view_binding :
    (checkCoreProgram { funcs := [{
      name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
      body := .letE "a" true .bufNew
        (.letE "b" true .bufNew
          (.letE "w" false (.view (.var "a"))
            (.letE "r" false (.len (.var "w"))
              (.letE "w" false (.view (.var "b"))
                (.doE [.push (.var "a") (.intLit 1),
                       .bin .add (.var "r") (.len (.var "w"))])))))
    }] }).isEmpty = true := by decide

theorem rejects_missing_probe :
    (checkCoreProgram { funcs := [{
      name := "helper", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
      body := .intLit 1
    }] }).contains .C0101 = true := by decide

theorem rejects_mview_return_sig :
    (checkCoreProgram { funcs := [
      { name := "bad", params := [{ name := "v", ty := .buf, mode := .mut }],
        ret := .mview, uses := none, isPublic := false, fromParam := none,
        body := .mview (.var "v") },
      { name := "probe", params := [], ret := .int, uses := none, isPublic := false, fromParam := none,
        body := .intLit 0 }
    ] }).contains .C0105 = true := by decide

end Slime.Ownership.CoreSlimeCheck
