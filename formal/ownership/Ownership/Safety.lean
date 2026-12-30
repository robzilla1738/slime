import Ownership.Places

/-!
# Ownership.Safety — Machine-checked ownership soundness, progress, and preservation

Purely static ownership checker (`checkStmt`) and independent operational
semantics (`execStmt` over `RState`, which contains **NO** ghost loan list and
**NO** linear ledger).  Per-region epochs are keyed by `(path, range, colFields)`
so disjoint sibling fields, disjoint half-open subslices, and disjoint
`columns<T>` projections can mutate independently without invalidating each
other, while overlapping accesses bump the epoch and invalidate stale views.

Covers:
- Moves, unique ownership, single-free (`freedCount ≤ 1`), and `@linear` resources.
- Shared and exclusive (`mut`) views, field projections, half-open subslices
  (composed ranges), disjoint column projections, reborrows with frozen parents,
  view reassignment, and `*out_slot` local-borrow escape prevention.
- Containers (`Vec`/`Buf`/`Map`/`table`/`columns`) with `storeView`/`loadView`
  stored-source loan transfer (closing all 43 E05 stale-view mechanisms),
  container moves transferring stored loans, `tableRemove`, and `columnsPop`.
- Closures (`Fn`/`FnMut`/`FnOnce`) with shared/`mut` captures and single-call
  `FnOnce` enforcement.
- Control flow (`ifBranch` and `whileLoop`) preserving `SimRel` for **all**
  `k : Nat` iterations via invariant checking.
- Explicit positive & negative proved theorems for every major L02/E05/spec rule.

Zero `sorry`, zero `admit`, zero custom axioms, zero `partial`, zero `unsafe`.
-/

namespace Slime.Ownership.Safety

open Slime.Ownership

abbrev Var := Nat
abbrev Region := Nat

/-- Key identifying a projected slice/column access within an owning region. -/
structure AccessKey where
  path : List StaticProj
  range : Option BorrowRange := none
  colFields : Option (List Nat) := none
  deriving Repr, BEq, DecidableEq

def keysOverlap (indices : Nat → IndexFact) (a b : AccessKey) : Bool :=
  pathsOverlap indices a.path b.path &&
  optRangesOverlap a.range b.range &&
  colFieldsOverlap a.colFields b.colFields

theorem keysOverlap_symm (indices : Nat → IndexFact) (a b : AccessKey) :
    keysOverlap indices a b = keysOverlap indices b a := by
  unfold keysOverlap
  rw [pathsOverlap_symm indices a.path b.path]
  have hr : optRangesOverlap a.range b.range = optRangesOverlap b.range a.range := by
    cases a.range with
    | none => cases b.range <;> rfl
    | some ra =>
        cases b.range with
        | none => rfl
        | some rb => exact rangesOverlap_symm ra rb
  rw [hr, colFieldsOverlap_symm a.colFields b.colFields]

/-- A captured borrow source `(region, key, epochAtCreation)`. -/
structure Source where
  region : Region
  key : AccessKey
  epoch : Nat
  deriving Repr, BEq, DecidableEq

/-- Static binding metadata. -/
inductive SBinding where
  | unbound
  | scalar
  | owned (r : Region) (isLinear : Bool)
  | view (sources : List Source) (isMut : Bool)
  | closure (captures : List Source) (isMutEnv : Bool) (isOnce : Bool) (consumed : Bool)
  deriving Repr, BEq, DecidableEq

/-- Runtime value stored in a variable (no ghost loans). -/
inductive RVal where
  | unbound
  | scalar
  | owned (r : Region)
  | view (sources : List Source) (isMut : Bool)
  | closure (captures : List Source) (isMutEnv : Bool) (isOnce : Bool) (consumed : Bool)
  deriving Repr, BEq, DecidableEq

/-- Runtime heap object (`freedCount` proves zero double-free; `epoch` is
    path/range/column-sensitive so disjoint sibling writes leave sibling epochs intact). -/
structure MemObj where
  alive : Bool
  epoch : AccessKey → Nat
  freedCount : Nat
  stored : List Source

/-- Pure operational state — NO ghost loan table, NO linear ledger. -/
structure RState where
  env : Var → RVal
  mem : Region → MemObj

/-- Static loan entry (mirrors L02 `ActiveBorrow` with optional reborrow parent). -/
structure Loan where
  borrower : Var
  target : Region
  key : AccessKey
  isMut : Bool
  parent : Option Var := none
  deriving Repr, BEq, DecidableEq

/-- Pure static checker state. -/
structure CheckState where
  env : Var → SBinding
  epoch : Region → AccessKey → Nat
  allocated : Region → Bool
  live : Region → Bool
  stored : Region → List Source
  loans : List Loan
  paramRegions : Nat
  indices : Nat → IndexFact

inductive SafetyFault where
  | useAfterFree
  | doubleFree
  | useAfterMove
  | staleView
  | exclusivityViolation
  | unconsumedLinear
  | borrowEscape
  | invalidState
  deriving Repr, BEq, DecidableEq

inductive ExecResult where
  | ok (rs : RState)
  | fault (k : SafetyFault)

def MemObj.dead : MemObj :=
  { alive := false, epoch := fun _ => 0, freedCount := 0, stored := [] }

def initRuntime : RState :=
  { env := fun _ => .unbound, mem := fun _ => MemObj.dead }

def initCheck (paramRegions : Nat := 0) (indices : Nat → IndexFact := fun _ => .unseen) :
    CheckState :=
  { env := fun _ => .unbound
    epoch := fun _ _ => 0
    allocated := fun _ => false
    live := fun _ => false
    stored := fun _ => []
    loans := []
    paramRegions := paramRegions
    indices := indices }

def bumpEpochFn (indices : Nat → IndexFact) (ep : AccessKey → Nat) (k : AccessKey) :
    AccessKey → Nat :=
  fun q => if keysOverlap indices q k then ep q + 1 else ep q

def bumpEpochAll (ep : AccessKey → Nat) : AccessKey → Nat :=
  fun q => ep q + 1

def RState.setEnv (rs : RState) (v : Var) (val : RVal) : RState :=
  { rs with env := fun x => if x = v then val else rs.env x }

def RState.setMem (rs : RState) (r : Region) (obj : MemObj) : RState :=
  { rs with mem := fun x => if x = r then obj else rs.mem x }

def CheckState.setEnv (cs : CheckState) (v : Var) (b : SBinding) : CheckState :=
  { cs with env := fun x => if x = v then b else cs.env x }

def CheckState.setEpoch (cs : CheckState) (r : Region) (ep : AccessKey → Nat) : CheckState :=
  { cs with epoch := fun x => if x = r then ep else cs.epoch x }

def CheckState.setAlloc (cs : CheckState) (r : Region) (a : Bool) : CheckState :=
  { cs with allocated := fun x => if x = r then a else cs.allocated x }

def CheckState.setLive (cs : CheckState) (r : Region) (l : Bool) : CheckState :=
  { cs with live := fun x => if x = r then l else cs.live x }

def CheckState.setStored (cs : CheckState) (r : Region) (xs : List Source) : CheckState :=
  { cs with stored := fun x => if x = r then xs else cs.stored x }

def loanConflictsKey (indices : Nat → IndexFact) (l : Loan)
    (r : Region) (k : AccessKey) (needWrite : Bool) : Bool :=
  (l.target == r) && (needWrite || l.isMut) && keysOverlap indices l.key k

def anyLoanConflicts (indices : Nat → IndexFact) (loans : List Loan)
    (r : Region) (k : AccessKey) (needWrite : Bool) : Bool :=
  loans.any (fun l => loanConflictsKey indices l r k needWrite)

def anyLoanConflictsExcept (indices : Nat → IndexFact) (loans : List Loan)
    (skip : Option Var) (r : Region) (k : AccessKey) (needWrite : Bool) : Bool :=
  loans.any (fun l =>
    (skip != some l.borrower) && loanConflictsKey indices l r k needWrite)

def noLoanOnRegion (loans : List Loan) (r : Region) : Bool :=
  loans.all (fun l => l.target != r)

def hasActiveChildLoan (loans : List Loan) (parent : Var) : Bool :=
  loans.any (fun l => l.parent == some parent)

def dropLoansFor (loans : List Loan) (v : Var) : List Loan :=
  loans.filter (fun l => l.borrower != v)

def transferBorrower (loans : List Loan) (src dst : Var) : List Loan :=
  loans.map (fun l =>
    let b := if l.borrower == src then dst else l.borrower
    let p := match l.parent with
      | some pv => if pv == src then some dst else some pv
      | none => none
    { l with borrower := b, parent := p })

def loansOfSources (borrower : Var) (isMut : Bool) (parent : Option Var)
    (sources : List Source) : List Loan :=
  sources.map (fun s => {
    borrower := borrower
    target := s.region
    key := s.key
    isMut := isMut
    parent := parent
  })

def setLoansFor (loans : List Loan) (v : Var) (b : SBinding) : List Loan :=
  let rest := dropLoansFor loans v
  match b with
  | .view srcs isMut => loansOfSources v isMut none srcs ++ rest
  | .closure caps isMut _ _ => loansOfSources v isMut none caps ++ rest
  | _ => rest

def validSourceRT (rs : RState) (s : Source) : Bool :=
  let o := rs.mem s.region
  o.alive && (o.epoch s.key == s.epoch)

def validSourcesRT (rs : RState) (srcs : List Source) : Bool :=
  srcs.all (validSourceRT rs)

/-- Core ownership statements covering moves, views, reborrows, subslices,
    collections, closures, `@linear`, `*out_slot` writes, and table removals. -/
inductive Stmt where
  | alloc (v : Var) (r : Region) (isLinear : Bool)
  | move (src dst : Var)
  | drop (v : Var)
  | consumeLinear (v : Var)
  | borrow (dst owner : Var) (path : List StaticProj) (isMut : Bool)
      (range : Option BorrowRange) (colFields : Option (List Nat))
  | borrowFromView (dst src : Var) (isMut : Bool) (subRange : Option BorrowRange)
  | reassignView (dst owner : Var) (path : List StaticProj) (isMut : Bool)
  | readVar (v : Var)
  | writeOwner (v : Var) (path : List StaticProj)
  | writeView (v : Var)
  | writeDerefOut (localSlot : Option Var) (src : Var)
  | storeView (container view : Var)
  | loadView (dst container : Var)
  | tableRemove (table : Var)
  | columnsPop (col dst : Var)
  | makeClosure (dst captured : Var) (isMutCapture : Bool) (isOnce : Bool)
  | callClosure (fnVar : Var)
  deriving Repr

-- ---------------------------------------------------------------------------
-- Pure operational semantics (NO ghost loans!)

def execStmt (indices : Nat → IndexFact) (rs : RState) : Stmt → ExecResult
  | .alloc v r _ =>
      let o := rs.mem r
      if o.alive || o.freedCount > 0 then .fault .invalidState
      else
        .ok ((rs.setEnv v (.owned r)).setMem r {
          alive := true, epoch := fun _ => 0, freedCount := 0, stored := []
        })
  | .move src dst =>
      match rs.env src, rs.env dst with
      | .owned r, .unbound =>
          let o := rs.mem r
          if !o.alive then .fault .useAfterFree
          else if !validSourcesRT rs o.stored then .fault .staleView
          else
            .ok (((rs.setEnv src .unbound).setEnv dst (.owned r)).setMem r
              { o with epoch := bumpEpochAll o.epoch })
      | .unbound, _ => .fault .useAfterMove
      | _, _ => .fault .invalidState
  | .drop v =>
      match rs.env v with
      | .unbound => .ok rs
      | .scalar => .ok (rs.setEnv v .unbound)
      | .view _ _ => .ok (rs.setEnv v .unbound)
      | .closure _ _ _ _ => .ok (rs.setEnv v .unbound)
      | .owned r =>
          let o := rs.mem r
          if o.freedCount > 0 then .fault .doubleFree
          else if !o.alive then .fault .useAfterFree
          else
            .ok ((rs.setEnv v .unbound).setMem r {
              alive := false, epoch := bumpEpochAll o.epoch,
              freedCount := o.freedCount + 1, stored := []
            })
  | .consumeLinear v =>
      match rs.env v with
      | .owned r =>
          let o := rs.mem r
          if o.freedCount > 0 then .fault .doubleFree
          else if !o.alive then .fault .useAfterFree
          else
            .ok ((rs.setEnv v .unbound).setMem r {
              alive := false, epoch := bumpEpochAll o.epoch,
              freedCount := o.freedCount + 1, stored := []
            })
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .borrow dst owner path isMut range colFields =>
      match rs.env owner with
      | .owned r =>
          let o := rs.mem r
          if !o.alive then .fault .useAfterFree
          else
            let k : AccessKey := { path := path, range := range, colFields := colFields }
            let s : Source := { region := r, key := k, epoch := o.epoch k }
            .ok (rs.setEnv dst (.view [s] isMut))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .borrowFromView dst src isMut subRange =>
      match rs.env src with
      | .view srcs srcMut =>
          if !validSourcesRT rs srcs then .fault .staleView
          else if isMut && !srcMut then .fault .exclusivityViolation
          else
            let srcs' := srcs.map (fun s =>
              let k' := match subRange with
                | none => s.key
                | some sr => { s.key with range := composeBorrowRange s.key.range sr }
              { region := s.region, key := k', epoch := (rs.mem s.region).epoch k' })
            .ok (rs.setEnv dst (.view srcs' isMut))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .reassignView dst owner path isMut =>
      match rs.env owner with
      | .owned r =>
          let o := rs.mem r
          if !o.alive then .fault .useAfterFree
          else
            let k : AccessKey := { path := path }
            let s : Source := { region := r, key := k, epoch := o.epoch k }
            .ok (rs.setEnv dst (.view [s] isMut))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .readVar v =>
      match rs.env v with
      | .unbound => .fault .useAfterMove
      | .scalar => .ok rs
      | .owned r =>
          if !(rs.mem r).alive then .fault .useAfterFree
          else if !validSourcesRT rs (rs.mem r).stored then .fault .staleView
          else .ok rs
      | .view srcs _ =>
          if validSourcesRT rs srcs then .ok rs else .fault .staleView
      | .closure caps _ _ consumed =>
          if consumed then .fault .useAfterMove
          else if validSourcesRT rs caps then .ok rs
          else .fault .staleView
  | .writeOwner v path =>
      match rs.env v with
      | .owned r =>
          let o := rs.mem r
          if !o.alive then .fault .useAfterFree
          else
            let k : AccessKey := { path := path }
            .ok (rs.setMem r { o with epoch := bumpEpochFn indices o.epoch k })
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .writeView v =>
      match rs.env v with
      | .view [s] true =>
          if !validSourceRT rs s then .fault .staleView
          else
            let o := rs.mem s.region
            let ep' := bumpEpochFn indices o.epoch s.key
            let s' := { s with epoch := ep' s.key }
            .ok ((rs.setMem s.region { o with epoch := ep' }).setEnv v (.view [s'] true))
      | .view _ false => .fault .exclusivityViolation
      | .view _ true => .fault .invalidState
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .writeDerefOut none src =>
      match rs.env src with
      | .view srcs _ =>
          if validSourcesRT rs srcs then .ok rs else .fault .staleView
      | .unbound => .fault .useAfterMove
      | _ => .ok rs
  | .writeDerefOut (some slot) src =>
      match rs.env slot, rs.env src with
      | .owned rc, .view srcs _ =>
          let o := rs.mem rc
          if !o.alive then .fault .useAfterFree
          else if !validSourcesRT rs srcs then .fault .staleView
          else .ok (rs.setMem rc { o with stored := srcs ++ o.stored })
      | .unbound, _ => .fault .useAfterMove
      | _, .unbound => .fault .useAfterMove
      | _, _ => .fault .invalidState
  | .storeView container view =>
      match rs.env container, rs.env view with
      | .owned rc, .view srcs _ =>
          let o := rs.mem rc
          if !o.alive then .fault .useAfterFree
          else if !validSourcesRT rs srcs then .fault .staleView
          else .ok (rs.setMem rc { o with stored := srcs ++ o.stored })
      | .unbound, _ => .fault .useAfterMove
      | _, .unbound => .fault .useAfterMove
      | _, _ => .fault .invalidState
  | .loadView dst container =>
      match rs.env container with
      | .owned rc =>
          let o := rs.mem rc
          if !o.alive then .fault .useAfterFree
          else if !validSourcesRT rs o.stored then .fault .staleView
          else .ok (rs.setEnv dst (.view o.stored false))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .tableRemove table =>
      match rs.env table with
      | .owned rt =>
          let o := rs.mem rt
          if !o.alive then .fault .useAfterFree
          else .ok (rs.setMem rt { o with epoch := bumpEpochAll o.epoch })
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .columnsPop col dst =>
      match rs.env col, rs.env dst with
      | .owned rc, .unbound =>
          let o := rs.mem rc
          if !o.alive then .fault .useAfterFree
          else if !validSourcesRT rs o.stored then .fault .staleView
          else
            .ok ((rs.setEnv dst (.view o.stored false)).setMem rc
              { o with epoch := bumpEpochAll o.epoch })
      | .unbound, _ => .fault .useAfterMove
      | _, _ => .fault .invalidState
  | .makeClosure dst captured isMutCap isOnce =>
      match rs.env captured with
      | .owned r =>
          let o := rs.mem r
          if !o.alive then .fault .useAfterFree
          else
            let k : AccessKey := { path := [] }
            let s : Source := { region := r, key := k, epoch := o.epoch k }
            .ok (rs.setEnv dst (.closure [s] isMutCap isOnce false))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState
  | .callClosure fnVar =>
      match rs.env fnVar with
      | .closure caps isMutCap isOnce consumed =>
          if consumed then .fault .useAfterMove
          else if !validSourcesRT rs caps then .fault .staleView
          else .ok (rs.setEnv fnVar (.closure caps isMutCap isOnce isOnce))
      | .unbound => .fault .useAfterMove
      | _ => .fault .invalidState

-- ---------------------------------------------------------------------------
-- Pure static ownership checker (NEVER calls `execStmt`!)

def bindingIsUnbound : SBinding → Bool
  | .unbound => true
  | _ => false

def checkStmt (cs : CheckState) : Stmt → Option CheckState
  | .alloc v r isLinear =>
      if !bindingIsUnbound (cs.env v) || cs.allocated r then none
      else
        some (((cs.setEnv v (.owned r isLinear)).setEpoch r (fun _ => 0)).setAlloc r true
          |>.setLive r true |>.setStored r [])
  | .move src dst =>
      if src == dst || !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env src with
        | .owned r isLin =>
            if !cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src then none
            else
              let loans' := transferBorrower cs.loans src dst
              let cs' := ((cs.setEnv src .unbound).setEnv dst (.owned r isLin)).setEpoch r
                (bumpEpochAll (cs.epoch r))
              some { cs' with loans := loans' }
        | _ => none
  | .drop v =>
      if hasActiveChildLoan cs.loans v then none
      else
        match cs.env v with
        | .unbound => some cs
        | .scalar | .view _ _ | .closure _ _ _ _ =>
            some { (cs.setEnv v .unbound) with loans := setLoansFor cs.loans v .unbound }
        | .owned r false =>
            if !cs.live r || !noLoanOnRegion cs.loans r then none
            else
              let cs' := ((cs.setEnv v .unbound).setLive r false).setEpoch r
                (bumpEpochAll (cs.epoch r)) |>.setStored r []
              some { cs' with loans := setLoansFor cs.loans v .unbound }
        | .owned _ true => none
  | .consumeLinear v =>
      if hasActiveChildLoan cs.loans v then none
      else
        match cs.env v with
        | .owned r true =>
            if !cs.live r || !noLoanOnRegion cs.loans r then none
            else
              let cs' := ((cs.setEnv v .unbound).setLive r false).setEpoch r
                (bumpEpochAll (cs.epoch r)) |>.setStored r []
              some { cs' with loans := setLoansFor cs.loans v .unbound }
        | _ => none
  | .borrow dst owner path isMut range colFields =>
      if !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env owner with
        | .owned r _ =>
            let k : AccessKey := { path := path, range := range, colFields := colFields }
            if !cs.live r then none
            else if anyLoanConflicts cs.indices cs.loans r k isMut then none
            else
              let s : Source := { region := r, key := k, epoch := cs.epoch r k }
              let b : SBinding := .view [s] isMut
              some { (cs.setEnv dst b) with loans := setLoansFor cs.loans dst b }
        | _ => none
  | .borrowFromView dst src isMut subRange =>
      if !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env src with
        | .view srcs srcMut =>
            if isMut && !srcMut then none
            else if hasActiveChildLoan cs.loans src then none
            else
              let srcs' := srcs.map (fun s =>
                let k' := match subRange with
                  | none => s.key
                  | some sr => { s.key with range := composeBorrowRange s.key.range sr }
                { region := s.region, key := k', epoch := cs.epoch s.region k' })
              let childLoans := loansOfSources dst isMut (some src) srcs'
              some { (cs.setEnv dst (.view srcs' isMut)) with
                loans := childLoans ++ dropLoansFor cs.loans dst }
        | _ => none
  | .reassignView dst owner path isMut =>
      if hasActiveChildLoan cs.loans dst then none
      else
        match cs.env dst, cs.env owner with
        | .owned _ _, _ => none
        | _, .owned r _ =>
            let k : AccessKey := { path := path }
            if !cs.live r then none
            else if anyLoanConflictsExcept cs.indices cs.loans (some dst) r k isMut then none
            else
              let s : Source := { region := r, key := k, epoch := cs.epoch r k }
              let b : SBinding := .view [s] isMut
              some { (cs.setEnv dst b) with loans := setLoansFor cs.loans dst b }
        | _, _ => none
  | .readVar v =>
      if hasActiveChildLoan cs.loans v then none
      else
        match cs.env v with
        | .unbound => none
        | .scalar => some cs
        | .owned r _ =>
            if !cs.live r then none
            else if anyLoanConflicts cs.indices cs.loans r { path := [] } false then none
            else some cs
        | .view _ _ => some cs
        | .closure _ _ _ false => some cs
        | .closure _ _ _ true => none
  | .writeOwner v path =>
      match cs.env v with
      | .owned r _ =>
          let k : AccessKey := { path := path }
          if !cs.live r then none
          else if anyLoanConflicts cs.indices cs.loans r k true then none
          else some (cs.setEpoch r (bumpEpochFn cs.indices (cs.epoch r) k))
      | _ => none
  | .writeView v =>
      if hasActiveChildLoan cs.loans v then none
      else
        match cs.env v with
        | .view [s] true =>
            if anyLoanConflictsExcept cs.indices cs.loans (some v) s.region s.key true then none
            else
              let ep' := bumpEpochFn cs.indices (cs.epoch s.region) s.key
              let s' := { s with epoch := ep' s.key }
              let b : SBinding := .view [s'] true
              some { ((cs.setEpoch s.region ep').setEnv v b) with
                loans := setLoansFor cs.loans v b }
        | _ => none
  | .writeDerefOut none src =>
      match cs.env src with
      | .unbound => none
      | .view srcs _ =>
          if srcs.any (fun s => s.region ≥ cs.paramRegions) then none
          else some cs
      | _ => some cs
  | .writeDerefOut (some slot) src =>
      match cs.env slot, cs.env src with
      | .owned rc _, .view srcs _ =>
          if !cs.live rc || !noLoanOnRegion cs.loans rc then none
          else
            let slotLoans := loansOfSources slot false none srcs
            some { (cs.setStored rc (srcs ++ cs.stored rc)) with
              loans := slotLoans ++ cs.loans }
      | _, _ => none
  | .storeView container view =>
      match cs.env container, cs.env view with
      | .owned rc _, .view srcs _ =>
          if !cs.live rc || !noLoanOnRegion cs.loans rc then none
          else
            let containerLoans := loansOfSources container false none srcs
            some { (cs.setStored rc (srcs ++ cs.stored rc)) with
              loans := containerLoans ++ cs.loans }
      | _, _ => none
  | .loadView dst container =>
      if !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env container with
        | .owned rc _ =>
            if !cs.live rc then none
            else
              let srcs := cs.stored rc
              let b : SBinding := .view srcs false
              some { (cs.setEnv dst b) with loans := setLoansFor cs.loans dst b }
        | _ => none
  | .tableRemove table =>
      match cs.env table with
      | .owned rt _ =>
          if !cs.live rt || !noLoanOnRegion cs.loans rt then none
          else some (cs.setEpoch rt (bumpEpochAll (cs.epoch rt)))
      | _ => none
  | .columnsPop col dst =>
      if col == dst || !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env col with
        | .owned rc _ =>
            if !cs.live rc || !noLoanOnRegion cs.loans rc then none
            else
              let srcs := cs.stored rc
              let b : SBinding := .view srcs false
              let cs' := (cs.setEnv dst b).setEpoch rc (bumpEpochAll (cs.epoch rc))
              some { cs' with loans := setLoansFor cs'.loans dst b }
        | _ => none
  | .makeClosure dst captured isMutCap isOnce =>
      if !bindingIsUnbound (cs.env dst) then none
      else
        match cs.env captured with
        | .owned r _ =>
            let k : AccessKey := { path := [] }
            if !cs.live r then none
            else if anyLoanConflicts cs.indices cs.loans r k isMutCap then none
            else
              let s : Source := { region := r, key := k, epoch := cs.epoch r k }
              let b : SBinding := .closure [s] isMutCap isOnce false
              some { (cs.setEnv dst b) with loans := setLoansFor cs.loans dst b }
        | _ => none
  | .callClosure fnVar =>
      match cs.env fnVar with
      | .closure caps isMutCap isOnce false =>
          some (cs.setEnv fnVar (.closure caps isMutCap isOnce isOnce))
      | _ => none

def checkScopeExit (cs : CheckState) (vars : List Var) : Bool :=
  vars.all (fun v =>
    match cs.env v with
    | .owned _ true => false
    | _ => true)

-- ---------------------------------------------------------------------------
-- Simulation Relation `SimRel`

def bindingMatches : SBinding → RVal → Prop
  | .unbound, .unbound => True
  | .scalar, .scalar => True
  | .owned r _, .owned r' => r = r'
  | .view s m, .view s' m' => s = s' ∧ m = m'
  | .closure c m o u, .closure c' m' o' u' => c = c' ∧ m = m' ∧ o = o' ∧ u = u'
  | _, _ => False

/-- Strong simulation invariant relating static `CheckState` to pure operational `RState`.
    Note `loansMatch*` now records exact `lo.key = src.key`, so path/range/column-disjoint
    writes preserve all non-overlapping views and stored sources. -/
structure SimRel (cs : CheckState) (rs : RState) : Prop where
  envMatch : ∀ v, bindingMatches (cs.env v) (rs.env v)
  metaEpoch : ∀ r k, cs.epoch r k = (rs.mem r).epoch k
  metaLive : ∀ r, cs.live r = (rs.mem r).alive
  metaStored : ∀ r, cs.stored r = (rs.mem r).stored
  unallocDead : ∀ r, cs.allocated r = false →
    (rs.mem r).alive = false ∧ (rs.mem r).freedCount = 0 ∧ (rs.mem r).stored = []
  liveNeverFreed : ∀ r, (rs.mem r).alive = true → (rs.mem r).freedCount = 0
  freedAtMostOne : ∀ r, (rs.mem r).freedCount ≤ 1
  deadNoStored : ∀ r, (rs.mem r).alive = false → (rs.mem r).stored = []
  uniqueOwner : ∀ v1 v2 r l1 l2,
    cs.env v1 = .owned r l1 → cs.env v2 = .owned r l2 → v1 = v2
  ownerAlive : ∀ v r l, cs.env v = .owned r l → (rs.mem r).alive = true
  loansMatchViews : ∀ v s m, cs.env v = .view s m →
    ∀ src ∈ s, ∃ lo ∈ cs.loans, lo.borrower = v ∧ lo.target = src.region ∧ lo.key = src.key
  loansMatchClosures : ∀ v c m o u, cs.env v = .closure c m o u →
    ∀ src ∈ c, ∃ lo ∈ cs.loans, lo.borrower = v ∧ lo.target = src.region ∧ lo.key = src.key
  loansMatchStored : ∀ v r l, cs.env v = .owned r l →
    ∀ src ∈ (rs.mem r).stored,
      ∃ lo ∈ cs.loans, lo.borrower = v ∧ lo.target = src.region ∧ lo.key = src.key
  storedOwnedBy : ∀ r, (rs.mem r).stored ≠ [] → ∃ v l, cs.env v = .owned r l
  viewsValid : ∀ v s m, cs.env v = .view s m → validSourcesRT rs s = true
  closuresValid : ∀ v c m o u, cs.env v = .closure c m o u → validSourcesRT rs c = true
  storedValid : ∀ r, (rs.mem r).alive = true → validSourcesRT rs (rs.mem r).stored = true

theorem simRel_init (paramRegions : Nat := 0)
    (indices : Nat → IndexFact := fun _ => .unseen) :
    SimRel (initCheck paramRegions indices) initRuntime := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro _; trivial
  · intro _ _; rfl
  · intro _; rfl
  · intro _; rfl
  · intro _ _; exact ⟨rfl, rfl, rfl⟩
  · intro _ h; simp [initRuntime, MemObj.dead] at h
  · intro _; simp [initRuntime, MemObj.dead]
  · intro _ _; rfl
  · intro _ _ _ _ _ h; simp [initCheck] at h
  · intro _ _ _ h; simp [initCheck] at h
  · intro _ _ _ h; simp [initCheck] at h
  · intro _ _ _ _ _ h; simp [initCheck] at h
  · intro _ _ _ h; simp [initCheck] at h
  · intro _ h; simp [initRuntime, MemObj.dead] at h
  · intro _ _ _ h; simp [initCheck] at h
  · intro _ _ _ _ _ h; simp [initCheck] at h
  · intro _ h; simp [initRuntime, MemObj.dead] at h

-- ---------------------------------------------------------------------------
-- Helper lemmas

private theorem noLoan_ne (loans : List Loan) (r : Region)
    (h : noLoanOnRegion loans r = true) : ∀ lo ∈ loans, lo.target ≠ r := by
  intro lo hm heq
  have := List.all_eq_true.mp h lo hm
  simp [heq] at this

private theorem anyLoanConflicts_false_all (indices : Nat → IndexFact) (loans : List Loan)
    (r : Region) (k : AccessKey) (nw : Bool)
    (h : anyLoanConflicts indices loans r k nw = false) :
    ∀ lo ∈ loans, loanConflictsKey indices lo r k nw = false := by
  intro lo hm
  cases hx : loanConflictsKey indices lo r k nw with
  | false => rfl
  | true =>
      have ht : anyLoanConflicts indices loans r k nw = true :=
        List.any_eq_true.mpr ⟨lo, hm, hx⟩
      rw [h] at ht; cases ht

private theorem anyLoanConflictsExcept_false_all (indices : Nat → IndexFact) (loans : List Loan)
    (skip : Option Var) (r : Region) (k : AccessKey) (nw : Bool)
    (h : anyLoanConflictsExcept indices loans skip r k nw = false) :
    ∀ lo ∈ loans, skip ≠ some lo.borrower →
      loanConflictsKey indices lo r k nw = false := by
  intro lo hm hne
  cases hx : loanConflictsKey indices lo r k nw with
  | false => rfl
  | true =>
      have hsk : (skip != some lo.borrower) = true := by simp [hne]
      have ht : anyLoanConflictsExcept indices loans skip r k nw = true :=
        List.any_eq_true.mpr ⟨lo, hm, by rw [hsk, hx]; rfl⟩
      rw [h] at ht; cases ht

private theorem validSourceRT_setMem_ne (rs : RState) (r : Region) (o : MemObj) (s : Source)
    (hne : s.region ≠ r) : validSourceRT (rs.setMem r o) s = validSourceRT rs s := by
  simp [validSourceRT, RState.setMem, hne]

private theorem validSourcesRT_setMem_none (rs : RState) (r : Region) (o : MemObj)
    (srcs : List Source) (hnone : ∀ s ∈ srcs, s.region ≠ r) :
    validSourcesRT (rs.setMem r o) srcs = validSourcesRT rs srcs := by
  induction srcs with
  | nil => rfl
  | cons s rest ih =>
      unfold validSourcesRT at ih ⊢
      simp [validSourceRT_setMem_ne rs r o s (hnone s (List.Mem.head rest)),
        ih (fun x hx => hnone x (List.Mem.tail s hx))]

private theorem validSourcesRT_mem_of_noLoan (loans : List Loan) (rs : RState) (r : Region)
    (o : MemObj) (srcs : List Source) (hnone : noLoanOnRegion loans r = true)
    (hcov : ∀ s ∈ srcs, ∃ lo ∈ loans, lo.target = s.region)
    (hv : validSourcesRT rs srcs = true) :
    validSourcesRT (rs.setMem r o) srcs = true := by
  rw [validSourcesRT_setMem_none rs r o srcs]
  · exact hv
  · intro s hs heq
    obtain ⟨lo, hm, ht⟩ := hcov s hs
    exact noLoan_ne loans r hnone lo hm (ht.trans heq)

private theorem validSourcesRT_bump_disjoint (indices : Nat → IndexFact) (rs : RState)
    (r : Region) (k : AccessKey) (srcs : List Source)
    (hdisj : ∀ s ∈ srcs, s.region = r → keysOverlap indices s.key k = false)
    (hv : validSourcesRT rs srcs = true) :
    validSourcesRT (rs.setMem r { rs.mem r with epoch := bumpEpochFn indices (rs.mem r).epoch k })
      srcs = true := by
  unfold validSourcesRT at hv ⊢
  rw [List.all_eq_true] at hv ⊢
  intro s hs
  have hs0 := hv s hs
  by_cases hsr : s.region = r
  · have hko := hdisj s hs hsr
    subst hsr
    simpa [validSourceRT, RState.setMem, bumpEpochFn, hko] using hs0
  · simpa [validSourceRT, RState.setMem, hsr] using hs0

private theorem mem_dropLoansFor_of_ne (loans : List Loan) (v : Var) (lo : Loan)
    (hm : lo ∈ loans) (hne : lo.borrower ≠ v) : lo ∈ dropLoansFor loans v := by
  unfold dropLoansFor; rw [List.mem_filter]; exact ⟨hm, by simp [hne]⟩

private theorem mem_setLoansFor_of_ne (loans : List Loan) (v : Var) (b : SBinding) (lo : Loan)
    (hm : lo ∈ loans) (hne : lo.borrower ≠ v) : lo ∈ setLoansFor loans v b := by
  have hd := mem_dropLoansFor_of_ne loans v lo hm hne
  unfold setLoansFor; cases b <;> simp [hd]

private theorem mem_loansOfSources (b : Var) (isMut : Bool) (parent : Option Var)
    (srcs : List Source) (s : Source) (hm : s ∈ srcs) :
    ∃ lo ∈ loansOfSources b isMut parent srcs,
      lo.borrower = b ∧ lo.target = s.region ∧ lo.key = s.key :=
  ⟨_, List.mem_map_of_mem hm, rfl, rfl, rfl⟩

private theorem transferBorrower_mem (loans : List Loan) (src dst : Var) (lo : Loan)
    (hm : lo ∈ loans) :
    ∃ lo' ∈ transferBorrower loans src dst,
      lo'.borrower = (if lo.borrower == src then dst else lo.borrower) ∧
      lo'.target = lo.target ∧ lo'.key = lo.key :=
  ⟨_, List.mem_map_of_mem hm, rfl, rfl, rfl⟩

private theorem env_rt_owned {cs : CheckState} {rs : RState} (hsim : SimRel cs rs)
    {v : Var} {r : Region} {l : Bool} (h : cs.env v = .owned r l) :
    rs.env v = .owned r := by
  have hm := hsim.envMatch v; rw [h] at hm
  cases hr : rs.env v <;> simp [hr, bindingMatches] at hm ⊢; exact hm.symm

private theorem env_rt_unbound {cs : CheckState} {rs : RState} (hsim : SimRel cs rs)
    {v : Var} (h : cs.env v = .unbound) : rs.env v = .unbound := by
  have hm := hsim.envMatch v; rw [h] at hm
  cases hr : rs.env v <;> simp [hr, bindingMatches] at hm ⊢

private theorem env_rt_view {cs : CheckState} {rs : RState} (hsim : SimRel cs rs)
    {v : Var} {s : List Source} {m : Bool} (h : cs.env v = .view s m) :
    rs.env v = .view s m := by
  have hm := hsim.envMatch v; rw [h] at hm
  cases hr : rs.env v <;> simp [hr, bindingMatches] at hm ⊢; exact ⟨hm.1.symm, hm.2.symm⟩

private theorem env_rt_closure {cs : CheckState} {rs : RState} (hsim : SimRel cs rs)
    {v : Var} {c : List Source} {m o u : Bool} (h : cs.env v = .closure c m o u) :
    rs.env v = .closure c m o u := by
  have hm := hsim.envMatch v; rw [h] at hm
  cases hr : rs.env v <;> simp [hr, bindingMatches] at hm ⊢
  exact ⟨hm.1.symm, hm.2.1.symm, hm.2.2.1.symm, hm.2.2.2.symm⟩

private theorem unbound_of_bool {b : SBinding} (h : bindingIsUnbound b = true) :
    b = .unbound := by
  cases b <;> simp [bindingIsUnbound] at h ⊢

private theorem region_absent_of_unalloc_valid {rs : RState}
    (r : Region) (hdead : (rs.mem r).alive = false)
    (srcs : List Source) (hv : validSourcesRT rs srcs = true) :
    ∀ s ∈ srcs, s.region ≠ r := by
  intro s hs heq
  have := List.all_eq_true.mp hv s hs
  simp [validSourceRT, heq, hdead] at this

-- ---------------------------------------------------------------------------
-- Reusable preservation lemmas

private theorem simRel_update_non_owner
    (cs : CheckState) (rs : RState) (hsim : SimRel cs rs)
    (dst : Var) (sb : SBinding) (rv : RVal) (loans' : List Loan)
    (hmatch : bindingMatches sb rv)
    (hnoOwned : ∀ r l, sb ≠ .owned r l)
    (hloansOther : ∀ lo ∈ cs.loans, lo.borrower ≠ dst → lo ∈ loans')
    (hloansDst : (∀ s m, sb = .view s m →
        ∀ src ∈ s, ∃ lo ∈ loans', lo.borrower = dst ∧ lo.target = src.region ∧ lo.key = src.key) ∧
      (∀ c m o u, sb = .closure c m o u →
        ∀ src ∈ c, ∃ lo ∈ loans', lo.borrower = dst ∧ lo.target = src.region ∧ lo.key = src.key))
    (hvalidDst : (∀ s m, sb = .view s m → validSourcesRT rs s = true) ∧
      (∀ c m o u, sb = .closure c m o u → validSourcesRT rs c = true))
    (hdstNotOwningStored : ∀ r l, cs.env dst = .owned r l → (rs.mem r).stored = []) :
    SimRel { (cs.setEnv dst sb) with loans := loans' } (rs.setEnv dst rv) := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro x; by_cases hx : x = dst <;> simp [CheckState.setEnv, RState.setEnv, hx, hmatch, hsim.envMatch x]
  · intro r k; exact hsim.metaEpoch r k
  · intro r; exact hsim.metaLive r
  · intro r; exact hsim.metaStored r
  · intro r ha; exact hsim.unallocDead r ha
  · intro r ha; exact hsim.liveNeverFreed r ha
  · intro r; exact hsim.freedAtMostOne r
  · intro r hd; exact hsim.deadNoStored r hd
  · intro v1 v2 r l1 l2 h1 h2
    simp only [CheckState.setEnv] at h1 h2
    by_cases hv1 : v1 = dst
    · simp only [hv1, ↓reduceIte] at h1; exact (hnoOwned r l1 h1).elim
    · by_cases hv2 : v2 = dst
      · simp only [hv2, ↓reduceIte] at h2; exact (hnoOwned r l2 h2).elim
      · simp only [hv1, hv2, ↓reduceIte] at h1 h2
        exact hsim.uniqueOwner v1 v2 r l1 l2 h1 h2
  · intro x r l hx
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · simp only [hxd, ↓reduceIte] at hx; exact (hnoOwned r l hx).elim
    · simp only [hxd, ↓reduceIte] at hx; exact hsim.ownerAlive x r l hx
  · intro x s m hx src hs
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · subst hxd; simp only [↓reduceIte] at hx; exact hloansDst.1 s m hx src hs
    · simp only [hxd, ↓reduceIte] at hx
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x s m hx src hs
      exact ⟨lo, hloansOther lo hm (by rw [hb]; exact hxd), hb, ht, hk⟩
  · intro x c m o u hx src hs
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · subst hxd; simp only [↓reduceIte] at hx; exact hloansDst.2 c m o u hx src hs
    · simp only [hxd, ↓reduceIte] at hx
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x c m o u hx src hs
      exact ⟨lo, hloansOther lo hm (by rw [hb]; exact hxd), hb, ht, hk⟩
  · intro x r l hx src hs
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · simp only [hxd, ↓reduceIte] at hx; exact (hnoOwned r l hx).elim
    · simp only [hxd, ↓reduceIte] at hx
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x r l hx src hs
      exact ⟨lo, hloansOther lo hm (by rw [hb]; exact hxd), hb, ht, hk⟩
  · intro r hne
    obtain ⟨v, l, hv⟩ := hsim.storedOwnedBy r hne
    by_cases hvd : v = dst
    · subst hvd; exact (hne (hdstNotOwningStored r l hv)).elim
    · exact ⟨v, l, by simp [CheckState.setEnv, hvd, hv]⟩
  · intro x s m hx
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · simp only [hxd, ↓reduceIte] at hx; exact hvalidDst.1 s m hx
    · simp only [hxd, ↓reduceIte] at hx; exact hsim.viewsValid x s m hx
  · intro x c m o u hx
    simp only [CheckState.setEnv] at hx
    by_cases hxd : x = dst
    · simp only [hxd, ↓reduceIte] at hx; exact hvalidDst.2 c m o u hx
    · simp only [hxd, ↓reduceIte] at hx; exact hsim.closuresValid x c m o u hx
  · intro r ha; exact hsim.storedValid r ha

private theorem simRel_bump_key
    (cs : CheckState) (rs : RState) (hsim : SimRel cs rs)
    (r : Region) (k : AccessKey) (halive : (rs.mem r).alive = true)
    (hdisj : ∀ lo ∈ cs.loans, lo.target = r → keysOverlap cs.indices lo.key k = false) :
    SimRel (cs.setEpoch r (bumpEpochFn cs.indices (cs.epoch r) k))
      (rs.setMem r { rs.mem r with epoch := bumpEpochFn cs.indices (rs.mem r).epoch k }) := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · exact hsim.envMatch
  · intro x q; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, bumpEpochFn, hsim.metaEpoch]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaEpoch x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, hsim.metaLive]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaLive x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, hsim.metaStored]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaStored x]
  · intro x ha
    by_cases hx : x = r
    · subst hx; have := hsim.unallocDead x ha; rw [halive] at this; cases this.1
    · simpa [RState.setMem, hx] using hsim.unallocDead x ha
  · intro x hx
    by_cases hx' : x = r
    · subst hx'; simpa [RState.setMem] using hsim.liveNeverFreed x halive
    · simpa [RState.setMem, hx'] using hsim.liveNeverFreed x (by simpa [RState.setMem, hx'] using hx)
  · intro x
    by_cases hx' : x = r
    · subst hx'; simpa [RState.setMem] using hsim.freedAtMostOne x
    · simpa [RState.setMem, hx'] using hsim.freedAtMostOne x
  · intro x hx
    by_cases hx' : x = r
    · subst hx'; simp [RState.setMem, halive] at hx
    · simpa [RState.setMem, hx'] using hsim.deadNoStored x (by simpa [RState.setMem, hx'] using hx)
  · exact hsim.uniqueOwner
  · intro x rx l hx
    by_cases hx' : rx = r
    · subst hx'; simpa [RState.setMem] using halive
    · simpa [RState.setMem, hx'] using hsim.ownerAlive x rx l hx
  · exact hsim.loansMatchViews
  · exact hsim.loansMatchClosures
  · intro x rx l hx s hs
    by_cases hx' : rx = r
    · subst hx'; exact hsim.loansMatchStored x rx l hx s (by simpa [RState.setMem] using hs)
    · exact hsim.loansMatchStored x rx l hx s (by simpa [RState.setMem, hx'] using hs)
  · intro x hne
    by_cases hx' : x = r
    · subst hx'; exact hsim.storedOwnedBy x (by simpa [RState.setMem] using hne)
    · exact hsim.storedOwnedBy x (by simpa [RState.setMem, hx'] using hne)
  · intro x s m hx
    apply validSourcesRT_bump_disjoint cs.indices rs r k s _ (hsim.viewsValid x s m hx)
    intro src hs hsr
    obtain ⟨lo, hm, _, ht, hk⟩ := hsim.loansMatchViews x s m hx src hs
    rw [← hk]
    exact hdisj lo hm (ht.trans hsr)
  · intro x c m o u hx
    apply validSourcesRT_bump_disjoint cs.indices rs r k c _ (hsim.closuresValid x c m o u hx)
    intro src hs hsr
    obtain ⟨lo, hm, _, ht, hk⟩ := hsim.loansMatchClosures x c m o u hx src hs
    rw [← hk]
    exact hdisj lo hm (ht.trans hsr)
  · intro x hx
    have hxa : (rs.mem x).alive = true := by
      by_cases hx' : x = r
      · subst hx'; exact halive
      · simpa [RState.setMem, hx'] using hx
    have hstEq : ((rs.setMem r { rs.mem r with epoch := bumpEpochFn cs.indices (rs.mem r).epoch k }).mem x).stored =
        (rs.mem x).stored := by
      by_cases hx' : x = r <;> simp [RState.setMem, hx']
    rw [hstEq]
    cases hst : (rs.mem x).stored with
    | nil => rfl
    | cons hd tl =>
        have hsn : (rs.mem x).stored ≠ [] := by rw [hst]; simp
        obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy x hsn
        have hv := hsim.storedValid x hxa
        have hres := validSourcesRT_bump_disjoint cs.indices rs r k (rs.mem x).stored
          (fun src hs hsr => by
            obtain ⟨lo, hm, _, ht, hk⟩ := hsim.loansMatchStored w x l hw src hs
            rw [← hk]; exact hdisj lo hm (ht.trans hsr))
          hv
        rw [hst] at hres; exact hres

private theorem simRel_bump_all_no_loan
    (cs : CheckState) (rs : RState) (hsim : SimRel cs rs)
    (r : Region) (halive : (rs.mem r).alive = true)
    (hnoLoan : noLoanOnRegion cs.loans r = true) :
    SimRel (cs.setEpoch r (bumpEpochAll (cs.epoch r)))
      (rs.setMem r { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch }) := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · exact hsim.envMatch
  · intro x q; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, bumpEpochAll, hsim.metaEpoch]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaEpoch x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, hsim.metaLive]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaLive x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setEpoch, RState.setMem, hsim.metaStored]
    · simp [CheckState.setEpoch, RState.setMem, hx, hsim.metaStored x]
  · intro x ha
    by_cases hx : x = r
    · subst hx; have := hsim.unallocDead x ha; rw [halive] at this; cases this.1
    · simpa [RState.setMem, hx] using hsim.unallocDead x ha
  · intro x hx
    by_cases hx' : x = r
    · subst hx'; simpa [RState.setMem] using hsim.liveNeverFreed x halive
    · simpa [RState.setMem, hx'] using hsim.liveNeverFreed x (by simpa [RState.setMem, hx'] using hx)
  · intro x
    by_cases hx' : x = r
    · subst hx'; simpa [RState.setMem] using hsim.freedAtMostOne x
    · simpa [RState.setMem, hx'] using hsim.freedAtMostOne x
  · intro x hx
    by_cases hx' : x = r
    · subst hx'; simp [RState.setMem, halive] at hx
    · simpa [RState.setMem, hx'] using hsim.deadNoStored x (by simpa [RState.setMem, hx'] using hx)
  · exact hsim.uniqueOwner
  · intro x rx l hx
    by_cases hx' : rx = r
    · subst hx'; simpa [RState.setMem] using halive
    · simpa [RState.setMem, hx'] using hsim.ownerAlive x rx l hx
  · exact hsim.loansMatchViews
  · exact hsim.loansMatchClosures
  · intro x rx l hx s hs
    by_cases hx' : rx = r
    · subst hx'; exact hsim.loansMatchStored x rx l hx s (by simpa [RState.setMem] using hs)
    · exact hsim.loansMatchStored x rx l hx s (by simpa [RState.setMem, hx'] using hs)
  · intro x hne
    by_cases hx' : x = r
    · subst hx'; exact hsim.storedOwnedBy x (by simpa [RState.setMem] using hne)
    · exact hsim.storedOwnedBy x (by simpa [RState.setMem, hx'] using hne)
  · intro x s m hx
    exact validSourcesRT_mem_of_noLoan cs.loans rs r _ s hnoLoan
      (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchViews x s m hx src hs; exact ⟨lo, hm, ht⟩)
      (hsim.viewsValid x s m hx)
  · intro x c m o u hx
    exact validSourcesRT_mem_of_noLoan cs.loans rs r _ c hnoLoan
      (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchClosures x c m o u hx src hs; exact ⟨lo, hm, ht⟩)
      (hsim.closuresValid x c m o u hx)
  · intro x hx
    have hxa : (rs.mem x).alive = true := by
      by_cases hx' : x = r
      · subst hx'; exact halive
      · simpa [RState.setMem, hx'] using hx
    have hstEq : ((rs.setMem r { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch }).mem x).stored =
        (rs.mem x).stored := by
      by_cases hx' : x = r <;> simp [RState.setMem, hx']
    rw [hstEq]
    cases hst : (rs.mem x).stored with
    | nil => rfl
    | cons hd tl =>
        have hsn : (rs.mem x).stored ≠ [] := by rw [hst]; simp
        obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy x hsn
        have hv := hsim.storedValid x hxa
        have hres := validSourcesRT_mem_of_noLoan cs.loans rs r
          { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch } (rs.mem x).stored hnoLoan
          (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchStored w x l hw src hs; exact ⟨lo, hm, ht⟩)
          hv
        rw [hst] at hres; exact hres

private theorem simRel_free_owned
    (cs : CheckState) (rs : RState) (hsim : SimRel cs rs) (v : Var) (r : Region) (isLin : Bool)
    (hv : cs.env v = .owned r isLin) (halive : (rs.mem r).alive = true)
    (hnoLoan : noLoanOnRegion cs.loans r = true) :
    SimRel
      { (((cs.setEnv v .unbound).setLive r false).setEpoch r (bumpEpochAll (cs.epoch r))).setStored r [] with
        loans := setLoansFor cs.loans v .unbound }
      ((rs.setEnv v .unbound).setMem r {
        alive := false, epoch := bumpEpochAll (rs.mem r).epoch,
        freedCount := (rs.mem r).freedCount + 1, stored := []
      }) := by
  have hfc0 : (rs.mem r).freedCount = 0 := hsim.liveNeverFreed r halive
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro x; by_cases hx : x = v
    · subst hx; simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, bindingMatches]
    · simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, hx]; exact hsim.envMatch x
  · intro x q; by_cases hx : x = r
    · subst hx; simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, bumpEpochAll, hsim.metaEpoch]
    · simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaEpoch x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv]
    · simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaLive x]
  · intro x; by_cases hx : x = r
    · subst hx; simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv]
    · simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaStored x]
  · intro x ha
    by_cases hxr : x = r
    · subst hxr; have := hsim.unallocDead x ha; rw [halive] at this; cases this.1
    · simpa [RState.setMem, RState.setEnv, hxr] using hsim.unallocDead x ha
  · intro x hx
    by_cases hxr : x = r
    · subst hxr; simp [RState.setMem] at hx
    · simpa [RState.setMem, RState.setEnv, hxr] using hsim.liveNeverFreed x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
  · intro x
    by_cases hxr : x = r
    · subst hxr; simp [RState.setMem, hfc0]
    · simpa [RState.setMem, RState.setEnv, hxr] using hsim.freedAtMostOne x
  · intro x hx
    by_cases hxr : x = r
    · subst hxr; simp [RState.setMem]
    · simpa [RState.setMem, RState.setEnv, hxr] using hsim.deadNoStored x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
  · intro v1 v2 rx l1 l2 h1 h2
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at h1 h2
    by_cases hv1 : v1 = v
    · simp [hv1] at h1
    · by_cases hv2 : v2 = v
      · simp [hv2] at h2
      · simp only [hv1, hv2, ↓reduceIte] at h1 h2
        exact hsim.uniqueOwner v1 v2 rx l1 l2 h1 h2
  · intro x rx l hx
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      have hne : rx ≠ r := by intro heq; subst heq; exact hxv (hsim.uniqueOwner x v rx l isLin hx hv)
      simpa [RState.setMem, RState.setEnv, hne] using hsim.ownerAlive x rx l hx
  · intro x s m hx src hs
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x s m hx src hs
      exact ⟨lo, mem_setLoansFor_of_ne cs.loans v .unbound lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
  · intro x c m o u hx src hs
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x c m o u hx src hs
      exact ⟨lo, mem_setLoansFor_of_ne cs.loans v .unbound lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
  · intro x rx l hx src hs
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      have hne : rx ≠ r := by intro heq; subst heq; exact hxv (hsim.uniqueOwner x v rx l isLin hx hv)
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x rx l hx src (by simpa [RState.setMem, RState.setEnv, hne] using hs)
      exact ⟨lo, mem_setLoansFor_of_ne cs.loans v .unbound lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
  · intro rx hne
    by_cases hxr : rx = r
    · subst hxr; simp [RState.setMem] at hne
    · obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx (by simpa [RState.setMem, RState.setEnv, hxr] using hne)
      have hwv : w ≠ v := by intro heq; subst heq; rw [hv] at hw; cases hw; exact hxr rfl
      exact ⟨w, l, by simp [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv, hwv, hw]⟩
  · intro x s m hx
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      exact validSourcesRT_mem_of_noLoan cs.loans rs r _ s hnoLoan
        (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchViews x s m hx src hs; exact ⟨lo, hm, ht⟩)
        (hsim.viewsValid x s m hx)
  · intro x c m o u hx
    simp only [CheckState.setStored, CheckState.setEpoch, CheckState.setLive, CheckState.setEnv] at hx
    by_cases hxv : x = v
    · simp [hxv] at hx
    · simp only [hxv, ↓reduceIte] at hx
      exact validSourcesRT_mem_of_noLoan cs.loans rs r _ c hnoLoan
        (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchClosures x c m o u hx src hs; exact ⟨lo, hm, ht⟩)
        (hsim.closuresValid x c m o u hx)
  · intro rx hx
    have hne : rx ≠ r := by intro h; subst h; simp [RState.setMem] at hx
    have hxa : (rs.mem rx).alive = true := by simpa [RState.setMem, RState.setEnv, hne] using hx
    have hstEq : (((rs.setEnv v .unbound).setMem r {
        alive := false, epoch := bumpEpochAll (rs.mem r).epoch,
        freedCount := (rs.mem r).freedCount + 1, stored := []
      }).mem rx).stored = (rs.mem rx).stored := by simp [RState.setMem, RState.setEnv, hne]
    rw [hstEq]
    cases hst : (rs.mem rx).stored with
    | nil => rfl
    | cons hd tl =>
        have hsn : (rs.mem rx).stored ≠ [] := by rw [hst]; simp
        obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx hsn
        have hvalid := hsim.storedValid rx hxa
        have hres := validSourcesRT_mem_of_noLoan cs.loans rs r
          { alive := false, epoch := bumpEpochAll (rs.mem r).epoch, freedCount := (rs.mem r).freedCount + 1, stored := [] }
          (rs.mem rx).stored hnoLoan
          (fun src hs => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchStored w rx l hw src hs; exact ⟨lo, hm, ht⟩)
          hvalid
        rw [hst] at hres; exact hres

private theorem simRel_storeView_step
    (cs : CheckState) (rs : RState) (hsim : SimRel cs rs)
    (container : Var) (rc : Region) (l : Bool) (srcs : List Source)
    (hc : cs.env container = .owned rc l)
    (halive : (rs.mem rc).alive = true)
    (hsrcValid : validSourcesRT rs srcs = true) :
    SimRel
      { cs.setStored rc (srcs ++ cs.stored rc) with
        loans := loansOfSources container false none srcs ++ cs.loans }
      (rs.setMem rc { rs.mem rc with stored := srcs ++ (rs.mem rc).stored }) := by
  have heq : ∀ src, validSourceRT (rs.setMem rc { rs.mem rc with stored := srcs ++ (rs.mem rc).stored }) src =
      validSourceRT rs src := by
    intro src; by_cases hr : src.region = rc <;> simp [validSourceRT, RState.setMem, hr]
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · exact hsim.envMatch
  · intro r k; by_cases hr : r = rc
    · subst hr; simp [CheckState.setStored, RState.setMem, hsim.metaEpoch]
    · simp [CheckState.setStored, RState.setMem, hr, hsim.metaEpoch r]
  · intro r; by_cases hr : r = rc
    · subst hr; simp [CheckState.setStored, RState.setMem, hsim.metaLive]
    · simp [CheckState.setStored, RState.setMem, hr, hsim.metaLive r]
  · intro r; by_cases hr : r = rc
    · subst hr; simp [CheckState.setStored, RState.setMem, hsim.metaStored]
    · simp [CheckState.setStored, RState.setMem, hr, hsim.metaStored r]
  · intro r ha
    by_cases hr : r = rc
    · subst hr; have := hsim.unallocDead r ha; rw [halive] at this; cases this.1
    · simpa [RState.setMem, hr] using hsim.unallocDead r ha
  · intro r hx
    by_cases hr : r = rc
    · subst hr; simpa [RState.setMem] using hsim.liveNeverFreed r halive
    · simpa [RState.setMem, hr] using hsim.liveNeverFreed r (by simpa [RState.setMem, hr] using hx)
  · intro r
    by_cases hr : r = rc
    · subst hr; simpa [RState.setMem] using hsim.freedAtMostOne r
    · simpa [RState.setMem, hr] using hsim.freedAtMostOne r
  · intro r hx
    by_cases hr : r = rc
    · subst hr; simp [RState.setMem, halive] at hx
    · simpa [RState.setMem, hr] using hsim.deadNoStored r (by simpa [RState.setMem, hr] using hx)
  · exact hsim.uniqueOwner
  · intro x r lx hx
    by_cases hr : r = rc
    · subst hr; simpa [RState.setMem] using halive
    · simpa [RState.setMem, hr] using hsim.ownerAlive x r lx hx
  · intro x s m hx src hs
    obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x s m hx src hs
    exact ⟨lo, List.mem_append_right _ hm, hb, ht, hk⟩
  · intro x c m o u hx src hs
    obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x c m o u hx src hs
    exact ⟨lo, List.mem_append_right _ hm, hb, ht, hk⟩
  · intro x r lx hx src hs
    by_cases hr : r = rc
    · subst hr
      have hxc : x = container := hsim.uniqueOwner x container r lx l hx hc
      subst hxc
      simp only [RState.setMem, ↓reduceIte, List.mem_append] at hs
      cases hs with
      | inl hin =>
          obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources x false none srcs src hin
          exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩
      | inr hold =>
          obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x r lx hx src hold
          exact ⟨lo, List.mem_append_right _ hm, hb, ht, hk⟩
    · simp only [RState.setMem, hr, ↓reduceIte] at hs
      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x r lx hx src hs
      exact ⟨lo, List.mem_append_right _ hm, hb, ht, hk⟩
  · intro r hne
    by_cases hr : r = rc
    · subst hr; exact ⟨container, l, hc⟩
    · exact hsim.storedOwnedBy r (by simpa [RState.setMem, hr] using hne)
  · intro x s m hx; simpa [validSourcesRT, heq] using hsim.viewsValid x s m hx
  · intro x c m o u hx; simpa [validSourcesRT, heq] using hsim.closuresValid x c m o u hx
  · intro r hx
    by_cases hr : r = rc
    · subst hr
      have h1 : validSourcesRT (rs.setMem r { rs.mem r with stored := srcs ++ (rs.mem r).stored }) srcs = true := by
        simpa [validSourcesRT, heq] using hsrcValid
      have h2 : validSourcesRT (rs.setMem r { rs.mem r with stored := srcs ++ (rs.mem r).stored }) (rs.mem r).stored = true := by
        simpa [validSourcesRT, heq] using hsim.storedValid r halive
      unfold validSourcesRT at h1 h2 ⊢
      have hst : ((rs.setMem r { rs.mem r with stored := srcs ++ (rs.mem r).stored }).mem r).stored =
          srcs ++ (rs.mem r).stored := by simp [RState.setMem]
      rw [hst, List.all_append, h1, h2]; rfl
    · have hxa : (rs.mem r).alive = true := by simpa [RState.setMem, hr] using hx
      have hv := hsim.storedValid r hxa
      unfold validSourcesRT at hv ⊢
      have hst : ((rs.setMem rc { rs.mem rc with stored := srcs ++ (rs.mem rc).stored }).mem r).stored = (rs.mem r).stored := by
        simp [RState.setMem, hr]
      rw [hst]
      simpa [heq] using hv

-- ---------------------------------------------------------------------------
-- Main Soundness Theorem: Progress + Preservation across ALL 17 Stmt forms!

theorem checkStmt_safe (cs cs' : CheckState) (rs : RState) (s : Stmt)
    (hsim : SimRel cs rs) (hchk : checkStmt cs s = some cs') :
    ∃ rs', execStmt cs.indices rs s = .ok rs' ∧ SimRel cs' rs' := by
  cases s with
  | alloc v r isLin =>
      unfold checkStmt at hchk
      by_cases hcond : (!bindingIsUnbound (cs.env v) || cs.allocated r) = true
      · simp [hcond] at hchk
      · have hcondF : (!bindingIsUnbound (cs.env v) || cs.allocated r) = false := by
          cases hx : (!bindingIsUnbound (cs.env v) || cs.allocated r) <;> simp_all
        simp only [hcondF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
        subst hchk
        simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hcondF
        obtain ⟨hunb, hunalloc⟩ := hcondF
        have ⟨hdead, hfc, _⟩ := hsim.unallocDead r hunalloc
        refine ⟨(rs.setEnv v (.owned r)).setMem r { alive := true, epoch := fun _ => 0, freedCount := 0, stored := [] }, ?_, ?_⟩
        · simp [execStmt, hdead, hfc]
        · refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
          · intro x; by_cases hx : x = v
            · subst hx; simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, bindingMatches]
            · simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx]; exact hsim.envMatch x
          · intro x q; by_cases hx : x = r <;> simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaEpoch x]
          · intro x; by_cases hx : x = r <;> simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaLive x]
          · intro x; by_cases hx : x = r <;> simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaStored x]
          · intro x ha
            have hxr : x ≠ r := by intro h; subst h; simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at ha
            have hxa : cs.allocated x = false := by simpa [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, hxr] using ha
            simpa [RState.setMem, RState.setEnv, hxr] using hsim.unallocDead x hxa
          · intro x hx
            by_cases hxr : x = r
            · subst hxr; simp [RState.setMem]
            · simpa [RState.setMem, RState.setEnv, hxr] using hsim.liveNeverFreed x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
          · intro x
            by_cases hxr : x = r
            · subst hxr; simp [RState.setMem]
            · simpa [RState.setMem, RState.setEnv, hxr] using hsim.freedAtMostOne x
          · intro x hx
            by_cases hxr : x = r
            · subst hxr; simp [RState.setMem] at hx
            · simpa [RState.setMem, RState.setEnv, hxr] using hsim.deadNoStored x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
          · intro v1 v2 rx l1 l2 h1 h2
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at h1 h2
            by_cases hv1 : v1 = v <;> by_cases hv2 : v2 = v
            · exact hv1.trans hv2.symm
            · simp only [hv1, hv2, ↓reduceIte, SBinding.owned.injEq] at h1 h2
              have := hsim.ownerAlive v2 rx l2 h2; rw [← h1.1, hdead] at this; cases this
            · simp only [hv1, hv2, ↓reduceIte, SBinding.owned.injEq] at h1 h2
              have := hsim.ownerAlive v1 rx l1 h1; rw [← h2.1, hdead] at this; cases this
            · simp only [hv1, hv2, ↓reduceIte] at h1 h2; exact hsim.uniqueOwner v1 v2 rx l1 l2 h1 h2
          · intro x rx l hx
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp only [hxv, ↓reduceIte, SBinding.owned.injEq] at hx; rw [← hx.1]; simp [RState.setMem]
            · simp only [hxv, ↓reduceIte] at hx
              by_cases hxr : rx = r
              · subst hxr; simp [RState.setMem]
              · simpa [RState.setMem, RState.setEnv, hxr] using hsim.ownerAlive x rx l hx
          · intro x sv m hx src hs
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp [hxv] at hx
            · simp only [hxv, ↓reduceIte] at hx; exact hsim.loansMatchViews x sv m hx src hs
          · intro x cv m o u hx src hs
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp [hxv] at hx
            · simp only [hxv, ↓reduceIte] at hx; exact hsim.loansMatchClosures x cv m o u hx src hs
          · intro x rx l hx src hs
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp only [hxv, ↓reduceIte, SBinding.owned.injEq] at hx
              rw [← hx.1] at hs; simp [RState.setMem, RState.setEnv] at hs
            · simp only [hxv, ↓reduceIte] at hx
              by_cases hxr : rx = r
              · subst hxr; simp [RState.setMem, RState.setEnv] at hs
              · exact hsim.loansMatchStored x rx l hx src (by simpa [RState.setMem, RState.setEnv, hxr] using hs)
          · intro rx hne
            by_cases hxr : rx = r
            · subst hxr; simp [RState.setMem] at hne
            · obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx (by simpa [RState.setMem, RState.setEnv, hxr] using hne)
              have hwv : w ≠ v := by intro h; subst h; rw [unbound_of_bool hunb] at hw; cases hw
              exact ⟨w, l, by simp [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv, hwv, hw]⟩
          · intro x sv m hx
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp [hxv] at hx
            · simp only [hxv, ↓reduceIte] at hx
              have hv := hsim.viewsValid x sv m hx
              rw [validSourcesRT_setMem_none _ r _ sv (region_absent_of_unalloc_valid r hdead sv hv)]
              exact hv
          · intro x cv m o u hx
            simp only [CheckState.setStored, CheckState.setLive, CheckState.setAlloc, CheckState.setEpoch, CheckState.setEnv] at hx
            by_cases hxv : x = v
            · simp [hxv] at hx
            · simp only [hxv, ↓reduceIte] at hx
              have hv := hsim.closuresValid x cv m o u hx
              rw [validSourcesRT_setMem_none _ r _ cv (region_absent_of_unalloc_valid r hdead cv hv)]
              exact hv
          · intro rx hx
            by_cases hxr : rx = r
            · subst hxr; simp [RState.setMem, validSourcesRT]
            · have hxa : (rs.mem rx).alive = true := by simpa [RState.setMem, RState.setEnv, hxr] using hx
              have hv := hsim.storedValid rx hxa
              have hstEq : (((rs.setEnv v (.owned r)).setMem r { alive := true, epoch := fun _ => 0, freedCount := 0, stored := [] }).mem rx).stored =
                  (rs.mem rx).stored := by simp [RState.setMem, RState.setEnv, hxr]
              rw [hstEq, validSourcesRT_setMem_none _ r _ _ (region_absent_of_unalloc_valid r hdead _ hv)]
              exact hv
  | move src dst =>
      unfold checkStmt at hchk
      by_cases hsd : (src == dst || !bindingIsUnbound (cs.env dst)) = true
      · simp [hsd] at hchk
      · have hsdF : (src == dst || !bindingIsUnbound (cs.env dst)) = false := by
          cases hx : (src == dst || !bindingIsUnbound (cs.env dst)) <;> simp_all
        simp only [hsdF, Bool.false_eq_true, ↓reduceIte] at hchk
        simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hsdF
        obtain ⟨hneq, hdstUnb⟩ := hsdF
        cases hsrc : cs.env src with
        | owned r isLin =>
            simp only [hsrc] at hchk
            by_cases hok : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) = true
            · simp [hok] at hchk
            · have hokF : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) = false := by
                cases hx : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) <;> simp_all
              simp only [hokF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
              subst hchk
              simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hokF
              obtain ⟨⟨hlive, hnoLoan⟩, _⟩ := hokF
              have hdstEq := unbound_of_bool hdstUnb
              have halive : (rs.mem r).alive = true := by rw [← hsim.metaLive r]; exact hlive
              have hstValid := hsim.storedValid r halive
              refine ⟨((rs.setEnv src .unbound).setEnv dst (.owned r)).setMem r
                  { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch }, ?_, ?_⟩
              · simp [execStmt, env_rt_owned hsim hsrc, env_rt_unbound hsim hdstEq, halive, hstValid]
              · refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
                · intro x
                  by_cases hxd : x = dst
                  · subst hxd; simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, bindingMatches]
                  · by_cases hxs : x = src
                    · subst hxs; simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hxd, bindingMatches]
                    · simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hxd, hxs, hsim.envMatch x]
                · intro x q; by_cases hx : x = r
                  · subst hx; simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, bumpEpochAll, hsim.metaEpoch]
                  · simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaEpoch x]
                · intro x; by_cases hx : x = r
                  · subst hx; simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hsim.metaLive]
                  · simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaLive x]
                · intro x; by_cases hx : x = r
                  · subst hx; simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hsim.metaStored]
                  · simp [CheckState.setEpoch, CheckState.setEnv, RState.setMem, RState.setEnv, hx, hsim.metaStored x]
                · intro x ha
                  by_cases hxr : x = r
                  · subst hxr; have := hsim.unallocDead x ha; rw [halive] at this; cases this.1
                  · simpa [RState.setMem, RState.setEnv, hxr] using hsim.unallocDead x ha
                · intro x hx
                  by_cases hxr : x = r
                  · subst hxr; simpa [RState.setMem, RState.setEnv] using hsim.liveNeverFreed x halive
                  · simpa [RState.setMem, RState.setEnv, hxr] using hsim.liveNeverFreed x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
                · intro x
                  by_cases hxr : x = r
                  · subst hxr; simpa [RState.setMem, RState.setEnv] using hsim.freedAtMostOne x
                  · simpa [RState.setMem, RState.setEnv, hxr] using hsim.freedAtMostOne x
                · intro x hx
                  by_cases hxr : x = r
                  · subst hxr; simp [RState.setMem, halive] at hx
                  · simpa [RState.setMem, RState.setEnv, hxr] using hsim.deadNoStored x (by simpa [RState.setMem, RState.setEnv, hxr] using hx)
                · intro v1 v2 rx l1 l2 h1 h2
                  simp only [CheckState.setEpoch, CheckState.setEnv] at h1 h2
                  by_cases hv1d : v1 = dst <;> by_cases hv2d : v2 = dst
                  · exact hv1d.trans hv2d.symm
                  · simp only [hv1d, hv2d, ↓reduceIte, SBinding.owned.injEq] at h1 h2
                    by_cases hv2s : v2 = src
                    · simp [hv2s] at h2
                    · simp only [hv2s, ↓reduceIte] at h2
                      exact (hv2s (hsim.uniqueOwner v2 src rx l2 isLin h2 (by rw [← h1.1]; exact hsrc))).elim
                  · simp only [hv1d, hv2d, ↓reduceIte, SBinding.owned.injEq] at h1 h2
                    by_cases hv1s : v1 = src
                    · simp [hv1s] at h1
                    · simp only [hv1s, ↓reduceIte] at h1
                      exact (hv1s (hsim.uniqueOwner v1 src rx l1 isLin h1 (by rw [← h2.1]; exact hsrc))).elim
                  · simp only [hv1d, hv2d, ↓reduceIte] at h1 h2
                    by_cases hv1s : v1 = src
                    · simp [hv1s] at h1
                    · by_cases hv2s : v2 = src
                      · simp [hv2s] at h2
                      · simp only [hv1s, hv2s, ↓reduceIte] at h1 h2
                        exact hsim.uniqueOwner v1 v2 rx l1 l2 h1 h2
                · intro x rx l hx
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · simp only [hxd, ↓reduceIte, SBinding.owned.injEq] at hx
                    rw [← hx.1]; simpa [RState.setMem] using halive
                  · simp only [hxd, ↓reduceIte] at hx
                    by_cases hxs : x = src
                    · simp [hxs] at hx
                    · simp only [hxs, ↓reduceIte] at hx
                      by_cases hxr : rx = r
                      · subst hxr; simpa [RState.setMem, RState.setEnv] using halive
                      · simpa [RState.setMem, RState.setEnv, hxr] using hsim.ownerAlive x rx l hx
                · intro x sv m hx s0 hs0
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · simp [hxd] at hx
                  · by_cases hxs : x = src
                    · subst hxs; simp [hxd] at hx
                    · simp only [hxd, hxs, ↓reduceIte] at hx
                      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x sv m hx s0 hs0
                      obtain ⟨lo', hm', hb', ht', hk'⟩ := transferBorrower_mem cs.loans src dst lo hm
                      have hbs : (lo.borrower == src) = false := by simp [hb, hxs]
                      exact ⟨lo', hm', by rw [hb', hbs]; exact hb, by rw [ht', ht], by rw [hk', hk]⟩
                · intro x cv m o u hx s0 hs0
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · simp [hxd] at hx
                  · by_cases hxs : x = src
                    · subst hxs; simp [hxd] at hx
                    · simp only [hxd, hxs, ↓reduceIte] at hx
                      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x cv m o u hx s0 hs0
                      obtain ⟨lo', hm', hb', ht', hk'⟩ := transferBorrower_mem cs.loans src dst lo hm
                      have hbs : (lo.borrower == src) = false := by simp [hb, hxs]
                      exact ⟨lo', hm', by rw [hb', hbs]; exact hb, by rw [ht', ht], by rw [hk', hk]⟩
                · intro x rx l hx s0 hs0
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · subst hxd; simp only [↓reduceIte, SBinding.owned.injEq] at hx
                    have hs0' : s0 ∈ (rs.mem r).stored := by rw [← hx.1] at hs0; simpa [RState.setMem, RState.setEnv] using hs0
                    obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored src r isLin hsrc s0 hs0'
                    obtain ⟨lo', hm', hb', ht', hk'⟩ := transferBorrower_mem cs.loans src x lo hm
                    have hbs : (lo.borrower == src) = true := by simp [hb]
                    exact ⟨lo', hm', by rw [hb', hbs]; rfl, by rw [ht', ht], by rw [hk', hk]⟩
                  · simp only [hxd, ↓reduceIte] at hx
                    by_cases hxs : x = src
                    · simp [hxs] at hx
                    · simp only [hxs, ↓reduceIte] at hx
                      have hs0' : s0 ∈ (rs.mem rx).stored := by
                        by_cases hxr : rx = r
                        · subst hxr; simpa [RState.setMem, RState.setEnv] using hs0
                        · simpa [RState.setMem, RState.setEnv, hxr] using hs0
                      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x rx l hx s0 hs0'
                      obtain ⟨lo', hm', hb', ht', hk'⟩ := transferBorrower_mem cs.loans src dst lo hm
                      have hbs : (lo.borrower == src) = false := by simp [hb, hxs]
                      exact ⟨lo', hm', by rw [hb', hbs]; exact hb, by rw [ht', ht], by rw [hk', hk]⟩
                · intro rx hne
                  have hne' : (rs.mem rx).stored ≠ [] := by
                    by_cases hxr : rx = r
                    · subst hxr; simpa [RState.setMem, RState.setEnv] using hne
                    · simpa [RState.setMem, RState.setEnv, hxr] using hne
                  obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx hne'
                  by_cases hws : w = src
                  · subst hws; rw [hsrc] at hw; cases hw
                    exact ⟨dst, isLin, by simp [CheckState.setEpoch, CheckState.setEnv]⟩
                  · have hwd : w ≠ dst := by intro h; subst h; rw [hdstEq] at hw; cases hw
                    exact ⟨w, l, by simp [CheckState.setEpoch, CheckState.setEnv, hwd, hws, hw]⟩
                · intro x sv m hx
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · simp [hxd] at hx
                  · by_cases hxs : x = src
                    · subst hxs; simp [hxd] at hx
                    · simp only [hxd, hxs, ↓reduceIte] at hx
                      have hres := validSourcesRT_mem_of_noLoan cs.loans rs r
                        { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch } sv hnoLoan
                        (fun s0 hs0 => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchViews x sv m hx s0 hs0; exact ⟨lo, hm, ht⟩)
                        (hsim.viewsValid x sv m hx)
                      exact hres
                · intro x cv m o u hx
                  simp only [CheckState.setEpoch, CheckState.setEnv] at hx
                  by_cases hxd : x = dst
                  · simp [hxd] at hx
                  · by_cases hxs : x = src
                    · subst hxs; simp [hxd] at hx
                    · simp only [hxd, hxs, ↓reduceIte] at hx
                      have hres := validSourcesRT_mem_of_noLoan cs.loans rs r
                        { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch } cv hnoLoan
                        (fun s0 hs0 => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchClosures x cv m o u hx s0 hs0; exact ⟨lo, hm, ht⟩)
                        (hsim.closuresValid x cv m o u hx)
                      exact hres
                · intro rx hx
                  have hxa : (rs.mem rx).alive = true := by
                    by_cases hxr : rx = r
                    · subst hxr; exact halive
                    · simpa [RState.setMem, RState.setEnv, hxr] using hx
                  have hstEq : ((((rs.setEnv src .unbound).setEnv dst (.owned r)).setMem r
                      { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch }).mem rx).stored =
                      (rs.mem rx).stored := by
                    by_cases hxr : rx = r <;> simp [RState.setMem, RState.setEnv, hxr]
                  rw [hstEq]
                  cases hst : (rs.mem rx).stored with
                  | nil => rfl
                  | cons hd tl =>
                      have hsn : (rs.mem rx).stored ≠ [] := by rw [hst]; simp
                      obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx hsn
                      have hvalid := hsim.storedValid rx hxa
                      have hres := validSourcesRT_mem_of_noLoan cs.loans rs r
                        { rs.mem r with epoch := bumpEpochAll (rs.mem r).epoch }
                        (rs.mem rx).stored hnoLoan
                        (fun s0 hs0 => by obtain ⟨lo, hm, _, ht, _⟩ := hsim.loansMatchStored w rx l hw s0 hs0; exact ⟨lo, hm, ht⟩)
                        hvalid
                      rw [hst] at hres; exact hres
        | _ => simp [hsrc] at hchk
  | drop v =>
      unfold checkStmt at hchk
      by_cases hch : hasActiveChildLoan cs.loans v = true
      · simp [hch] at hchk
      · simp only [hch, Bool.false_eq_true, ↓reduceIte] at hchk
        cases hv : cs.env v with
        | unbound =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            exact ⟨rs, by simp [execStmt, env_rt_unbound hsim hv], hsim⟩
        | scalar =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            have hrt : rs.env v = .scalar := by
              have := hsim.envMatch v; rw [hv] at this
              cases hr : rs.env v <;> simp [hr, bindingMatches] at this ⊢
            refine ⟨rs.setEnv v .unbound, by simp [execStmt, hrt], ?_⟩
            exact simRel_update_non_owner cs rs hsim v .unbound .unbound _
              trivial (fun _ _ h => by cases h)
              (fun lo hm hne => mem_setLoansFor_of_ne cs.loans v .unbound lo hm hne)
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              (fun _ _ h => by rw [hv] at h; cases h)
        | view srcs m =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            refine ⟨rs.setEnv v .unbound, by simp [execStmt, env_rt_view hsim hv], ?_⟩
            exact simRel_update_non_owner cs rs hsim v .unbound .unbound _
              trivial (fun _ _ h => by cases h)
              (fun lo hm hne => mem_setLoansFor_of_ne cs.loans v .unbound lo hm hne)
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              (fun _ _ h => by rw [hv] at h; cases h)
        | closure caps m o u =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            refine ⟨rs.setEnv v .unbound, by simp [execStmt, env_rt_closure hsim hv], ?_⟩
            exact simRel_update_non_owner cs rs hsim v .unbound .unbound _
              trivial (fun _ _ h => by cases h)
              (fun lo hm hne => mem_setLoansFor_of_ne cs.loans v .unbound lo hm hne)
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              ⟨(fun _ _ h => by cases h), (fun _ _ _ _ h => by cases h)⟩
              (fun _ _ h => by rw [hv] at h; cases h)
        | owned r isLin =>
            cases isLin with
            | true => simp [hv] at hchk
            | false =>
                simp only [hv] at hchk
                by_cases hok : (!cs.live r || !noLoanOnRegion cs.loans r) = true
                · simp [hok] at hchk
                · have hokF : (!cs.live r || !noLoanOnRegion cs.loans r) = false := by
                    cases hx : (!cs.live r || !noLoanOnRegion cs.loans r) <;> simp_all
                  simp only [hokF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                  subst hchk
                  simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hokF
                  obtain ⟨hlive, hnoLoan⟩ := hokF
                  have halive : (rs.mem r).alive = true := by rw [← hsim.metaLive r]; exact hlive
                  have hfc0 : (rs.mem r).freedCount = 0 := hsim.liveNeverFreed r halive
                  refine ⟨(rs.setEnv v .unbound).setMem r {
                    alive := false, epoch := bumpEpochAll (rs.mem r).epoch,
                    freedCount := (rs.mem r).freedCount + 1, stored := []
                  }, ?_, ?_⟩
                  · simp [execStmt, env_rt_owned hsim hv, hfc0, halive]
                  · exact simRel_free_owned cs rs hsim v r false hv halive hnoLoan
  | consumeLinear v =>
      unfold checkStmt at hchk
      by_cases hch : hasActiveChildLoan cs.loans v = true
      · simp [hch] at hchk
      · simp only [hch, Bool.false_eq_true, ↓reduceIte] at hchk
        cases hv : cs.env v with
        | owned r isLin =>
            cases isLin with
            | false => simp [hv] at hchk
            | true =>
                simp only [hv] at hchk
                by_cases hok : (!cs.live r || !noLoanOnRegion cs.loans r) = true
                · simp [hok] at hchk
                · have hokF : (!cs.live r || !noLoanOnRegion cs.loans r) = false := by
                    cases hx : (!cs.live r || !noLoanOnRegion cs.loans r) <;> simp_all
                  simp only [hokF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                  subst hchk
                  simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hokF
                  obtain ⟨hlive, hnoLoan⟩ := hokF
                  have halive : (rs.mem r).alive = true := by rw [← hsim.metaLive r]; exact hlive
                  have hfc0 : (rs.mem r).freedCount = 0 := hsim.liveNeverFreed r halive
                  refine ⟨(rs.setEnv v .unbound).setMem r {
                    alive := false, epoch := bumpEpochAll (rs.mem r).epoch,
                    freedCount := (rs.mem r).freedCount + 1, stored := []
                  }, ?_, ?_⟩
                  · simp [execStmt, env_rt_owned hsim hv, hfc0, halive]
                  · exact simRel_free_owned cs rs hsim v r true hv halive hnoLoan
        | _ => simp [hv] at hchk
  | borrow dst owner path isMut range colFields =>
      unfold checkStmt at hchk
      by_cases hunb : (!bindingIsUnbound (cs.env dst)) = true
      · simp [hunb] at hchk
      · have hunbF : bindingIsUnbound (cs.env dst) = true := by
          cases h : bindingIsUnbound (cs.env dst) <;> simp_all
        simp only [hunbF, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
        have hdstEq : cs.env dst = .unbound := unbound_of_bool hunbF
        cases ho : cs.env owner with
        | owned r isLin =>
            simp only [ho] at hchk
            by_cases hbad : (!cs.live r) = true
            · simp [hbad] at hchk
            · have hlive : cs.live r = true := by cases h : cs.live r <;> simp_all
              simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
              let k : AccessKey := { path := path, range := range, colFields := colFields }
              by_cases hcf : anyLoanConflicts cs.indices cs.loans r { path := path, range := range, colFields := colFields } isMut = true
              · simp [hcf] at hchk
              · have hcfF : anyLoanConflicts cs.indices cs.loans r { path := path, range := range, colFields := colFields } isMut = false := by
                  cases hx : anyLoanConflicts cs.indices cs.loans r { path := path, range := range, colFields := colFields } isMut <;> simp_all
                simp only [hcfF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                have halive : (rs.mem r).alive = true := by
                  rw [← hsim.metaLive r]; cases h : cs.live r <;> simp_all
                let src : Source := { region := r, key := k, epoch := cs.epoch r k }
                have hsrcValid : validSourcesRT rs [src] = true := by
                  simp [validSourcesRT, validSourceRT, src, halive, hsim.metaEpoch r k]
                refine ⟨rs.setEnv dst (.view [src] isMut), ?_, ?_⟩
                · simp [execStmt, env_rt_owned hsim ho, halive, src, k, hsim.metaEpoch r k]
                · exact simRel_update_non_owner cs rs hsim dst (.view [src] isMut) (.view [src] isMut) _
                    ⟨rfl, rfl⟩ (fun _ _ h => by cases h)
                    (fun lo hm hne => mem_setLoansFor_of_ne cs.loans dst _ lo hm hne)
                    ⟨(fun s' m' h s0 hs0 => by
                        cases h; simp only [List.mem_singleton] at hs0; subst hs0
                        obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst isMut none [src] src (by simp)
                        exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩),
                     (fun _ _ _ _ h => by cases h)⟩
                    ⟨(fun s' m' h => by cases h; exact hsrcValid),
                     (fun _ _ _ _ h => by cases h)⟩
                    (fun _ _ h => by rw [hdstEq] at h; cases h)
        | _ => simp [ho] at hchk
  | borrowFromView dst src isMut subRange =>
      unfold checkStmt at hchk
      by_cases hunb : (!bindingIsUnbound (cs.env dst)) = true
      · simp [hunb] at hchk
      · have hunbF : bindingIsUnbound (cs.env dst) = true := by
          cases h : bindingIsUnbound (cs.env dst) <;> simp_all
        simp only [hunbF, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
        have hdstEq : cs.env dst = .unbound := unbound_of_bool hunbF
        cases hs : cs.env src with
        | view srcs srcMut =>
            simp only [hs] at hchk
            by_cases hbad : (isMut && !srcMut) = true
            · simp [hbad] at hchk
            · have hbadF : (isMut && !srcMut) = false := by
                cases hx : (isMut && !srcMut) <;> simp_all
              simp only [hbadF, Bool.false_eq_true, ↓reduceIte] at hchk
              by_cases hch : hasActiveChildLoan cs.loans src = true
              · simp [hch] at hchk
              · have hchF : hasActiveChildLoan cs.loans src = false := by
                  cases hx : hasActiveChildLoan cs.loans src <;> simp_all
                simp only [hchF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                have hvalid := hsim.viewsValid src srcs srcMut hs
                let srcs' := srcs.map (fun s0 =>
                  let k' := match subRange with
                    | none => s0.key
                    | some sr => { s0.key with range := composeBorrowRange s0.key.range sr }
                  Source.mk s0.region k' (cs.epoch s0.region k'))
                have hsrcsEq : srcs.map (fun s0 =>
                    let k' := match subRange with
                      | none => s0.key
                      | some sr => { s0.key with range := composeBorrowRange s0.key.range sr }
                    Source.mk s0.region k' ((rs.mem s0.region).epoch k')) = srcs' := by
                  simp [srcs', hsim.metaEpoch]
                have hvalid' : validSourcesRT rs srcs' = true := by
                  unfold validSourcesRT at hvalid ⊢
                  rw [List.all_eq_true] at hvalid ⊢
                  intro x hx
                  simp only [srcs', List.mem_map] at hx
                  rcases hx with ⟨orig, horig, rfl⟩
                  have ho := hvalid orig horig
                  simp only [validSourceRT, Bool.and_eq_true, beq_iff_eq] at ho ⊢
                  exact ⟨ho.1, (hsim.metaEpoch orig.region _).symm⟩
                refine ⟨rs.setEnv dst (.view srcs' isMut), ?_, ?_⟩
                · simp [execStmt, env_rt_view hsim hs, hvalid, hbadF, hsrcsEq]
                · exact simRel_update_non_owner cs rs hsim dst (.view srcs' isMut) (.view srcs' isMut) _
                    ⟨rfl, rfl⟩ (fun _ _ h => by cases h)
                    (fun lo hm hne => List.mem_append_right _ (mem_dropLoansFor_of_ne cs.loans dst lo hm hne))
                    ⟨(fun s' m' h s0 hs0 => by
                        cases h
                        obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst isMut (some src) srcs' s0 hs0
                        exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩),
                     (fun _ _ _ _ h => by cases h)⟩
                    ⟨(fun s' m' h => by cases h; exact hvalid'),
                     (fun _ _ _ _ h => by cases h)⟩
                    (fun _ _ h => by rw [hdstEq] at h; cases h)
        | _ => simp [hs] at hchk
  | reassignView dst owner path isMut =>
      unfold checkStmt at hchk
      by_cases hch : hasActiveChildLoan cs.loans dst = true
      · simp [hch] at hchk
      · simp only [hch, Bool.false_eq_true, ↓reduceIte] at hchk
        have hdstNotOwner : ∀ r l, cs.env dst ≠ .owned r l := by
          intro r l heq; simp [heq] at hchk
        cases hd : cs.env dst with
        | owned r l => exact (hdstNotOwner r l hd).elim
        | _ =>
            simp only [hd] at hchk
            cases ho : cs.env owner with
            | owned r isLin =>
                simp only [ho] at hchk
                by_cases hbad : (!cs.live r) = true
                · simp [hbad] at hchk
                · have hlive : cs.live r = true := by cases h : cs.live r <;> simp_all
                  simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
                  let k : AccessKey := { path := path }
                  by_cases hcf : anyLoanConflictsExcept cs.indices cs.loans (some dst) r { path := path } isMut = true
                  · simp [hcf] at hchk
                  · have hcfF : anyLoanConflictsExcept cs.indices cs.loans (some dst) r { path := path } isMut = false := by
                      cases hx : anyLoanConflictsExcept cs.indices cs.loans (some dst) r { path := path } isMut <;> simp_all
                    simp only [hcfF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                    subst hchk
                    have halive : (rs.mem r).alive = true := by
                      rw [← hsim.metaLive r]; cases h : cs.live r <;> simp_all
                    let src : Source := { region := r, key := k, epoch := cs.epoch r k }
                    have hsrcValid : validSourcesRT rs [src] = true := by
                      simp [validSourcesRT, validSourceRT, src, halive, hsim.metaEpoch r k]
                    refine ⟨rs.setEnv dst (.view [src] isMut), ?_, ?_⟩
                    · simp [execStmt, env_rt_owned hsim ho, halive, src, k, hsim.metaEpoch r k]
                    · exact simRel_update_non_owner cs rs hsim dst (.view [src] isMut) (.view [src] isMut) _
                        ⟨rfl, rfl⟩ (fun _ _ h => by cases h)
                        (fun lo hm hne => mem_setLoansFor_of_ne cs.loans dst _ lo hm hne)
                        ⟨(fun s' m' h s0 hs0 => by
                            cases h; simp only [List.mem_singleton] at hs0; subst hs0
                            obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst isMut none [src] src (by simp)
                            exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩),
                         (fun _ _ _ _ h => by cases h)⟩
                        ⟨(fun s' m' h => by cases h; exact hsrcValid),
                         (fun _ _ _ _ h => by cases h)⟩
                        (fun r' l' h => (hdstNotOwner r' l' h).elim)
            | _ => simp [ho] at hchk
  | readVar v =>
      unfold checkStmt at hchk
      by_cases hch : hasActiveChildLoan cs.loans v = true
      · simp [hch] at hchk
      · simp only [hch, Bool.false_eq_true, ↓reduceIte] at hchk
        cases hv : cs.env v with
        | unbound => simp [hv] at hchk
        | scalar =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            have hrt : rs.env v = .scalar := by
              have := hsim.envMatch v; rw [hv] at this
              cases hr : rs.env v <;> simp [hr, bindingMatches] at this ⊢
            exact ⟨rs, by simp [execStmt, hrt], hsim⟩
        | owned r isLin =>
            simp only [hv] at hchk
            by_cases hbad : (!cs.live r) = true
            · simp [hbad] at hchk
            · have hlive : cs.live r = true := by cases h : cs.live r <;> simp_all
              simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
              by_cases hcf : anyLoanConflicts cs.indices cs.loans r { path := [] } false = true
              · simp [hcf] at hchk
              · have hcfF : anyLoanConflicts cs.indices cs.loans r { path := [] } false = false := by
                  cases hx : anyLoanConflicts cs.indices cs.loans r { path := [] } false <;> simp_all
                simp only [hcfF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                have halive : (rs.mem r).alive = true := by
                  rw [← hsim.metaLive r]; cases h : cs.live r <;> simp_all
                exact ⟨rs, by simp [execStmt, env_rt_owned hsim hv, halive, hsim.storedValid r halive], hsim⟩
        | view srcs m =>
            simp only [hv, Option.some.injEq] at hchk; subst hchk
            exact ⟨rs, by simp [execStmt, env_rt_view hsim hv, hsim.viewsValid v srcs m hv], hsim⟩
        | closure caps m o u =>
            cases u with
            | true => simp [hv] at hchk
            | false =>
                simp only [hv, Option.some.injEq] at hchk; subst hchk
                exact ⟨rs, by simp [execStmt, env_rt_closure hsim hv, hsim.closuresValid v caps m o false hv], hsim⟩
  | writeOwner v path =>
      unfold checkStmt at hchk
      cases hv : cs.env v with
      | owned r isLin =>
          simp only [hv] at hchk
          let k : AccessKey := { path := path }
          by_cases hbad : (!cs.live r) = true
          · simp [hbad] at hchk
          · have hlive : cs.live r = true := by cases h : cs.live r <;> simp_all
            simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
            by_cases hcf : anyLoanConflicts cs.indices cs.loans r { path := path } true = true
            · simp [hcf] at hchk
            · have hcfF : anyLoanConflicts cs.indices cs.loans r { path := path } true = false := by
                cases hx : anyLoanConflicts cs.indices cs.loans r { path := path } true <;> simp_all
              simp only [hcfF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
              subst hchk
              have halive : (rs.mem r).alive = true := by
                rw [← hsim.metaLive r]; cases h : cs.live r <;> simp_all
              have hdisj : ∀ lo ∈ cs.loans, lo.target = r → keysOverlap cs.indices lo.key k = false := by
                intro lo hm ht
                have hc := anyLoanConflicts_false_all cs.indices cs.loans r k true hcfF lo hm
                simpa [loanConflictsKey, ht] using hc
              exact ⟨rs.setMem r { rs.mem r with epoch := bumpEpochFn cs.indices (rs.mem r).epoch k },
                by simp [execStmt, env_rt_owned hsim hv, halive, k],
                simRel_bump_key cs rs hsim r k halive hdisj⟩
      | _ => simp [hv] at hchk
  | writeView v =>
      unfold checkStmt at hchk
      by_cases hch : hasActiveChildLoan cs.loans v = true
      · simp [hch] at hchk
      · simp only [hch, Bool.false_eq_true, ↓reduceIte] at hchk
        cases hv : cs.env v with
        | view srcs isMut =>
            cases srcs with
            | nil => simp [hv] at hchk
            | cons s rest =>
                cases rest with
                | cons _ _ => simp [hv] at hchk
                | nil =>
                    cases isMut with
                    | false => simp [hv] at hchk
                    | true =>
                        simp only [hv] at hchk
                        by_cases hcf : anyLoanConflictsExcept cs.indices cs.loans (some v) s.region s.key true = true
                        · simp [hcf] at hchk
                        · simp only [hcf, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                          subst hchk
                          have hcfF : anyLoanConflictsExcept cs.indices cs.loans (some v) s.region s.key true = false := by
                            cases hx : anyLoanConflictsExcept cs.indices cs.loans (some v) s.region s.key true <;> simp_all
                          have hvalidS : validSourceRT rs s = true := by
                            have := hsim.viewsValid v [s] true hv
                            simpa [validSourcesRT] using this
                          have halive : (rs.mem s.region).alive = true := by
                            simp only [validSourceRT, Bool.and_eq_true] at hvalidS; exact hvalidS.1
                          let ep' := bumpEpochFn cs.indices (rs.mem s.region).epoch s.key
                          let s' : Source := { s with epoch := ep' s.key }
                          have hdisj : ∀ lo ∈ cs.loans, lo.borrower ≠ v → lo.target = s.region →
                              keysOverlap cs.indices lo.key s.key = false := by
                            intro lo hm hne ht
                            have hc := anyLoanConflictsExcept_false_all cs.indices cs.loans (some v)
                              s.region s.key true hcfF lo hm (by intro hx; cases hx; exact hne rfl)
                            simpa [loanConflictsKey, ht] using hc
                          let rs1 := rs.setMem s.region { rs.mem s.region with epoch := ep' }
                          let cs1 := cs.setEpoch s.region (bumpEpochFn cs.indices (cs.epoch s.region) s.key)
                          have hs'Eq : { s with epoch := bumpEpochFn cs.indices (cs.epoch s.region) s.key s.key } = s' := by
                            have heqEp : cs.epoch s.region = (rs.mem s.region).epoch := funext (hsim.metaEpoch s.region)
                            simp [s', ep', heqEp]
                          refine ⟨rs1.setEnv v (.view [s'] true), ?_, ?_⟩
                          · simp [execStmt, env_rt_view hsim hv, hvalidS, rs1, s', ep']
                          · have hvalidNew : validSourcesRT rs1 [s'] = true := by
                              simp [validSourcesRT, validSourceRT, rs1, RState.setMem, halive, s', ep']
                            refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
                            · intro x; by_cases hx : x = v
                              · subst hx; simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, bindingMatches, hs'Eq]
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx]; exact hsim.envMatch x
                            · intro x q; by_cases hx : x = s.region
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, bumpEpochFn, ep', funext (hsim.metaEpoch s.region)]
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, hsim.metaEpoch x]
                            · intro x; by_cases hx : x = s.region
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, hsim.metaLive s.region]
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, hsim.metaLive x]
                            · intro x; by_cases hx : x = s.region
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, hsim.metaStored s.region]
                              · simp [CheckState.setEnv, RState.setEnv, rs1, CheckState.setEpoch, RState.setMem, hx, hsim.metaStored x]
                            · intro x ha
                              by_cases hx : x = s.region
                              · subst hx; have := hsim.unallocDead s.region ha; rw [halive] at this; cases this.1
                              · simpa [rs1, RState.setMem, RState.setEnv, hx] using hsim.unallocDead x ha
                            · intro x hx
                              by_cases hx' : x = s.region
                              · subst hx'; simpa [rs1, RState.setMem, RState.setEnv] using hsim.liveNeverFreed s.region halive
                              · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hsim.liveNeverFreed x (by simpa [rs1, RState.setMem, RState.setEnv, hx'] using hx)
                            · intro x
                              by_cases hx' : x = s.region
                              · subst hx'; simpa [rs1, RState.setMem, RState.setEnv] using hsim.freedAtMostOne s.region
                              · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hsim.freedAtMostOne x
                            · intro x hx
                              by_cases hx' : x = s.region
                              · subst hx'; simp [rs1, RState.setMem, RState.setEnv, halive] at hx
                              · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hsim.deadNoStored x (by simpa [rs1, RState.setMem, RState.setEnv, hx'] using hx)
                            · intro v1 v2 rx l1 l2 h1 h2
                              simp only [CheckState.setEnv] at h1 h2
                              by_cases hv1 : v1 = v
                              · simp [hv1] at h1
                              · by_cases hv2 : v2 = v
                                · simp [hv2] at h2
                                · simp only [hv1, hv2, ↓reduceIte] at h1 h2
                                  exact hsim.uniqueOwner v1 v2 rx l1 l2 h1 h2
                            · intro x rx l hx
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · simp [hxv] at hx
                              · simp only [hxv, ↓reduceIte] at hx
                                by_cases hx' : rx = s.region
                                · subst hx'; simpa [rs1, RState.setMem, RState.setEnv] using halive
                                · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hsim.ownerAlive x rx l hx
                            · intro x sv m hx s0 hs0
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · subst hxv; simp only [↓reduceIte, SBinding.view.injEq] at hx
                                cases hx.1; simp only [List.mem_singleton] at hs0; subst hs0
                                obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources x true none [s'] s' (by simp)
                                exact ⟨lo, by rw [hs'Eq]; exact List.mem_append_left _ hm, hb, ht, hk⟩
                              · simp only [hxv, ↓reduceIte] at hx
                                obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x sv m hx s0 hs0
                                exact ⟨lo, mem_setLoansFor_of_ne cs.loans v
                                  (.view [{ s with epoch := bumpEpochFn cs.indices (cs.epoch s.region) s.key s.key }] true)
                                  lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
                            · intro x cv m o u hx s0 hs0
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · simp [hxv] at hx
                              · simp only [hxv, ↓reduceIte] at hx
                                obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x cv m o u hx s0 hs0
                                exact ⟨lo, mem_setLoansFor_of_ne cs.loans v
                                  (.view [{ s with epoch := bumpEpochFn cs.indices (cs.epoch s.region) s.key s.key }] true)
                                  lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
                            · intro x rx l hx s0 hs0
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · simp [hxv] at hx
                              · simp only [hxv, ↓reduceIte] at hx
                                have hs0' : s0 ∈ (rs.mem rx).stored := by
                                  by_cases hx' : rx = s.region
                                  · subst hx'; simpa [rs1, RState.setMem, RState.setEnv] using hs0
                                  · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hs0
                                obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored x rx l hx s0 hs0'
                                exact ⟨lo, mem_setLoansFor_of_ne cs.loans v
                                  (.view [{ s with epoch := bumpEpochFn cs.indices (cs.epoch s.region) s.key s.key }] true)
                                  lo hm (by rw [hb]; exact hxv), hb, ht, hk⟩
                            · intro rx hne
                              have hne' : (rs.mem rx).stored ≠ [] := by
                                by_cases hx' : rx = s.region
                                · subst hx'; simpa [rs1, RState.setMem, RState.setEnv] using hne
                                · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hne
                              obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx hne'
                              have hwv : w ≠ v := by intro h; subst h; rw [hv] at hw; cases hw
                              exact ⟨w, l, by simp [CheckState.setEnv, CheckState.setEpoch, hwv, hw]⟩
                            · intro x sv m hx
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · subst hxv; simp only [↓reduceIte, SBinding.view.injEq] at hx
                                rw [← hx.1, hs'Eq]; exact hvalidNew
                              · simp only [hxv, ↓reduceIte] at hx
                                apply validSourcesRT_bump_disjoint cs.indices rs s.region s.key sv _ (hsim.viewsValid x sv m hx)
                                intro src hs hsr
                                obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchViews x sv m hx src hs
                                rw [← hk]
                                exact hdisj lo hm (by rw [hb]; exact hxv) (ht.trans hsr)
                            · intro x cv m o u hx
                              simp only [CheckState.setEnv] at hx
                              by_cases hxv : x = v
                              · simp [hxv] at hx
                              · simp only [hxv, ↓reduceIte] at hx
                                apply validSourcesRT_bump_disjoint cs.indices rs s.region s.key cv _ (hsim.closuresValid x cv m o u hx)
                                intro src hs hsr
                                obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchClosures x cv m o u hx src hs
                                rw [← hk]
                                exact hdisj lo hm (by rw [hb]; exact hxv) (ht.trans hsr)
                            · intro rx hx
                              have hxa : (rs.mem rx).alive = true := by
                                by_cases hx' : rx = s.region
                                · subst hx'; exact halive
                                · simpa [rs1, RState.setMem, RState.setEnv, hx'] using hx
                              have hstEq : ((rs1.setEnv v (.view [s'] true)).mem rx).stored = (rs.mem rx).stored := by
                                by_cases hx' : rx = s.region <;> simp [rs1, RState.setMem, RState.setEnv, hx']
                              rw [hstEq]
                              cases hst : (rs.mem rx).stored with
                              | nil => rfl
                              | cons hd tl =>
                                  have hsn : (rs.mem rx).stored ≠ [] := by rw [hst]; simp
                                  obtain ⟨w, l, hw⟩ := hsim.storedOwnedBy rx hsn
                                  have hwv : w ≠ v := by intro h; subst h; rw [hv] at hw; cases hw
                                  have hv0 := hsim.storedValid rx hxa
                                  have hres := validSourcesRT_bump_disjoint cs.indices rs s.region s.key (rs.mem rx).stored
                                    (fun src hs hsr => by
                                      obtain ⟨lo, hm, hb, ht, hk⟩ := hsim.loansMatchStored w rx l hw src hs
                                      rw [← hk]; exact hdisj lo hm (by rw [hb]; exact hwv) (ht.trans hsr))
                                    hv0
                                  rw [hst] at hres; exact hres
        | _ => simp [hv] at hchk
  | writeDerefOut localSlot src =>
      cases localSlot with
      | none =>
          unfold checkStmt at hchk
          cases hs : cs.env src with
          | unbound => simp [hs] at hchk
          | view srcs m =>
              simp only [hs] at hchk
              by_cases hbad : (srcs.any (fun s => s.region ≥ cs.paramRegions)) = true
              · simp [hbad] at hchk
              · simp only [hbad, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                exact ⟨rs, by simp [execStmt, env_rt_view hsim hs, hsim.viewsValid src srcs m hs], hsim⟩
          | scalar =>
              simp only [hs, Option.some.injEq] at hchk; subst hchk
              have hrt : rs.env src = .scalar := by
                have := hsim.envMatch src; rw [hs] at this
                cases hr : rs.env src <;> simp [hr, bindingMatches] at this ⊢
              exact ⟨rs, by simp [execStmt, hrt], hsim⟩
          | owned r isLin =>
              simp only [hs, Option.some.injEq] at hchk; subst hchk
              exact ⟨rs, by simp [execStmt, env_rt_owned hsim hs], hsim⟩
          | closure c m o u =>
              simp only [hs, Option.some.injEq] at hchk; subst hchk
              exact ⟨rs, by simp [execStmt, env_rt_closure hsim hs], hsim⟩
      | some slot =>
          unfold checkStmt at hchk
          cases hc : cs.env slot with
          | owned rc isLin =>
              cases hv : cs.env src with
              | view srcs m =>
                  simp only [hc, hv] at hchk
                  by_cases hbad : (!cs.live rc || !noLoanOnRegion cs.loans rc) = true
                  · simp [hbad] at hchk
                  · have hbadF : (!cs.live rc || !noLoanOnRegion cs.loans rc) = false := by
                      cases hx : (!cs.live rc || !noLoanOnRegion cs.loans rc) <;> simp_all
                    simp only [hbadF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                    subst hchk
                    simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
                    have halive : (rs.mem rc).alive = true := by rw [← hsim.metaLive rc]; exact hbadF.1
                    have hvalid := hsim.viewsValid src srcs m hv
                    exact ⟨rs.setMem rc { rs.mem rc with stored := srcs ++ (rs.mem rc).stored },
                      by simp [execStmt, env_rt_owned hsim hc, env_rt_view hsim hv, halive, hvalid],
                      simRel_storeView_step cs rs hsim slot rc isLin srcs hc halive hvalid⟩
              | _ => simp [hc, hv] at hchk
          | _ => simp [hc] at hchk
  | storeView container view =>
      unfold checkStmt at hchk
      cases hc : cs.env container with
      | owned rc isLin =>
          cases hv : cs.env view with
          | view srcs m =>
              simp only [hc, hv] at hchk
              by_cases hbad : (!cs.live rc || !noLoanOnRegion cs.loans rc) = true
              · simp [hbad] at hchk
              · have hbadF : (!cs.live rc || !noLoanOnRegion cs.loans rc) = false := by
                  cases hx : (!cs.live rc || !noLoanOnRegion cs.loans rc) <;> simp_all
                simp only [hbadF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
                have halive : (rs.mem rc).alive = true := by rw [← hsim.metaLive rc]; exact hbadF.1
                have hvalid := hsim.viewsValid view srcs m hv
                exact ⟨rs.setMem rc { rs.mem rc with stored := srcs ++ (rs.mem rc).stored },
                  by simp [execStmt, env_rt_owned hsim hc, env_rt_view hsim hv, halive, hvalid],
                  simRel_storeView_step cs rs hsim container rc isLin srcs hc halive hvalid⟩
          | _ => simp [hc, hv] at hchk
      | _ => simp [hc] at hchk
  | loadView dst container =>
      unfold checkStmt at hchk
      by_cases hunb : (!bindingIsUnbound (cs.env dst)) = true
      · simp [hunb] at hchk
      · have hunbF : bindingIsUnbound (cs.env dst) = true := by
          cases h : bindingIsUnbound (cs.env dst) <;> simp_all
        simp only [hunbF, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
        have hdstEq : cs.env dst = .unbound := unbound_of_bool hunbF
        cases hc : cs.env container with
        | owned rc isLin =>
            simp only [hc] at hchk
            by_cases hbad : (!cs.live rc) = true
            · simp [hbad] at hchk
            · have hlive : cs.live rc = true := by cases h : cs.live rc <;> simp_all
              simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
              subst hchk
              have halive : (rs.mem rc).alive = true := by
                rw [← hsim.metaLive rc]; cases h : cs.live rc <;> simp_all
              have hvalid := hsim.storedValid rc halive
              rw [hsim.metaStored rc]
              refine ⟨rs.setEnv dst (.view (rs.mem rc).stored false), ?_, ?_⟩
              · simp [execStmt, env_rt_owned hsim hc, halive, hvalid]
              · exact simRel_update_non_owner cs rs hsim dst (.view (rs.mem rc).stored false)
                  (.view (rs.mem rc).stored false) _ ⟨rfl, rfl⟩
                  (fun _ _ h => by cases h)
                  (fun lo hm hne => mem_setLoansFor_of_ne cs.loans dst _ lo hm hne)
                  ⟨(fun s' m' h s0 hs0 => by
                      cases h
                      obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst false none (rs.mem rc).stored s0 hs0
                      exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩),
                   (fun _ _ _ _ h => by cases h)⟩
                  ⟨(fun s' m' h => by cases h; exact hvalid),
                   (fun _ _ _ _ h => by cases h)⟩
                  (fun _ _ h => by rw [hdstEq] at h; cases h)
        | _ => simp [hc] at hchk
  | tableRemove table =>
      unfold checkStmt at hchk
      cases ht : cs.env table with
      | owned rt isLin =>
          simp only [ht] at hchk
          by_cases hbad : (!cs.live rt || !noLoanOnRegion cs.loans rt) = true
          · simp [hbad] at hchk
          · have hbadF : (!cs.live rt || !noLoanOnRegion cs.loans rt) = false := by
              cases hx : (!cs.live rt || !noLoanOnRegion cs.loans rt) <;> simp_all
            simp only [hbadF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
            subst hchk
            simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
            have halive : (rs.mem rt).alive = true := by rw [← hsim.metaLive rt]; exact hbadF.1
            exact ⟨rs.setMem rt { rs.mem rt with epoch := bumpEpochAll (rs.mem rt).epoch },
              by simp [execStmt, env_rt_owned hsim ht, halive],
              simRel_bump_all_no_loan cs rs hsim rt halive hbadF.2⟩
      | _ => simp [ht] at hchk
  | columnsPop col dst =>
      unfold checkStmt at hchk
      by_cases hcd : (col == dst || !bindingIsUnbound (cs.env dst)) = true
      · simp [hcd] at hchk
      · have hcdF : (col == dst || !bindingIsUnbound (cs.env dst)) = false := by
          cases hx : (col == dst || !bindingIsUnbound (cs.env dst)) <;> simp_all
        simp only [hcdF, Bool.false_eq_true, ↓reduceIte] at hchk
        simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hcdF
        have hdstEq := unbound_of_bool hcdF.2
        cases hc : cs.env col with
        | owned rc isLin =>
            simp only [hc] at hchk
            by_cases hbad : (!cs.live rc || !noLoanOnRegion cs.loans rc) = true
            · simp [hbad] at hchk
            · have hbadF : (!cs.live rc || !noLoanOnRegion cs.loans rc) = false := by
                cases hx : (!cs.live rc || !noLoanOnRegion cs.loans rc) <;> simp_all
              simp only [hbadF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
              subst hchk
              simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
              have halive : (rs.mem rc).alive = true := by rw [← hsim.metaLive rc]; exact hbadF.1
              have hvalid := hsim.storedValid rc halive
              have hsim1 := simRel_update_non_owner cs rs hsim dst
                (.view (rs.mem rc).stored false) (.view (rs.mem rc).stored false)
                (setLoansFor cs.loans dst (.view (rs.mem rc).stored false))
                ⟨rfl, rfl⟩ (fun _ _ h => by cases h)
                (fun lo hm hne => mem_setLoansFor_of_ne cs.loans dst _ lo hm hne)
                ⟨fun s' m' h s0 hs0 => by
                    cases h
                    obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst false none (rs.mem rc).stored s0 hs0
                    exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩,
                 fun _ _ _ _ h => by cases h⟩
                ⟨fun s' m' h => by cases h; exact hvalid,
                 fun _ _ _ _ h => by cases h⟩
                (fun _ _ h => by rw [hdstEq] at h; cases h)
              have hnoNew : noLoanOnRegion (setLoansFor cs.loans dst (.view (rs.mem rc).stored false)) rc = true := by
                unfold noLoanOnRegion setLoansFor
                simp only [List.all_append, Bool.and_eq_true]
                refine ⟨?_, ?_⟩
                · rw [List.all_eq_true]
                  intro lo hm
                  simp only [loansOfSources, List.mem_map] at hm
                  rcases hm with ⟨s0, hs0, rfl⟩
                  obtain ⟨lo0, hm0, _, ht0, _⟩ := hsim.loansMatchStored col rc isLin hc s0 hs0
                  have hne := noLoan_ne cs.loans rc hbadF.2 lo0 hm0
                  simp [show s0.region ≠ rc from fun heq => hne (ht0.trans heq)]
                · rw [List.all_eq_true]
                  intro lo hm
                  have hm' := (List.mem_filter.mp hm).1
                  have hne := noLoan_ne cs.loans rc hbadF.2 lo hm'
                  simp [hne]
              have halive1 : ((rs.setEnv dst (.view (rs.mem rc).stored false)).mem rc).alive = true := halive
              have hsim2 := simRel_bump_all_no_loan _ _ hsim1 rc halive1 hnoNew
              refine ⟨(rs.setEnv dst (.view (rs.mem rc).stored false)).setMem rc
                  { rs.mem rc with epoch := bumpEpochAll (rs.mem rc).epoch }, ?_, ?_⟩
              · simp [execStmt, env_rt_owned hsim hc, env_rt_unbound hsim hdstEq, halive, hvalid]
              · have hstEq : (({ (cs.setEnv dst (.view (rs.mem rc).stored false)) with
                    loans := setLoansFor cs.loans dst (.view (rs.mem rc).stored false) }).setEpoch rc
                    (bumpEpochAll (cs.epoch rc))) =
                    { ((cs.setEnv dst (.view (rs.mem rc).stored false)).setEpoch rc (bumpEpochAll (cs.epoch rc))) with
                      loans := setLoansFor cs.loans dst (.view (rs.mem rc).stored false) } := rfl
                rw [hsim.metaStored rc]
                exact hsim2
        | _ => simp [hc] at hchk
  | makeClosure dst captured isMutCap isOnce =>
      unfold checkStmt at hchk
      by_cases hunb : (!bindingIsUnbound (cs.env dst)) = true
      · simp [hunb] at hchk
      · have hunbF : bindingIsUnbound (cs.env dst) = true := by
          cases h : bindingIsUnbound (cs.env dst) <;> simp_all
        simp only [hunbF, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
        have hdstEq : cs.env dst = .unbound := unbound_of_bool hunbF
        cases hc : cs.env captured with
        | owned r isLin =>
            simp only [hc] at hchk
            let k : AccessKey := { path := [] }
            by_cases hbad : (!cs.live r) = true
            · simp [hbad] at hchk
            · have hlive : cs.live r = true := by cases h : cs.live r <;> simp_all
              simp only [hlive, Bool.not_true, Bool.false_eq_true, ↓reduceIte] at hchk
              by_cases hcf : anyLoanConflicts cs.indices cs.loans r { path := [] } isMutCap = true
              · simp [hcf] at hchk
              · have hcfF : anyLoanConflicts cs.indices cs.loans r { path := [] } isMutCap = false := by
                  cases hx : anyLoanConflicts cs.indices cs.loans r { path := [] } isMutCap <;> simp_all
                simp only [hcfF, Bool.false_eq_true, ↓reduceIte, Option.some.injEq] at hchk
                subst hchk
                have halive : (rs.mem r).alive = true := by
                  rw [← hsim.metaLive r]; cases h : cs.live r <;> simp_all
                let src : Source := { region := r, key := k, epoch := cs.epoch r k }
                have hvalid : validSourcesRT rs [src] = true := by
                  simp [validSourcesRT, validSourceRT, src, halive, hsim.metaEpoch r k]
                refine ⟨rs.setEnv dst (.closure [src] isMutCap isOnce false), ?_, ?_⟩
                · simp [execStmt, env_rt_owned hsim hc, halive, src, k, hsim.metaEpoch r k]
                · exact simRel_update_non_owner cs rs hsim dst
                    (.closure [src] isMutCap isOnce false) (.closure [src] isMutCap isOnce false) _
                    ⟨rfl, rfl, rfl, rfl⟩ (fun _ _ h => by cases h)
                    (fun lo hm hne => mem_setLoansFor_of_ne cs.loans dst _ lo hm hne)
                    ⟨(fun _ _ h => by cases h),
                     (fun c' m' o' u' h s0 hs0 => by
                       cases h; simp only [List.mem_singleton] at hs0; subst hs0
                       obtain ⟨lo, hm, hb, ht, hk⟩ := mem_loansOfSources dst isMutCap none [src] src (by simp)
                       exact ⟨lo, List.mem_append_left _ hm, hb, ht, hk⟩)⟩
                    ⟨(fun _ _ h => by cases h),
                     (fun c' m' o' u' h => by cases h; exact hvalid)⟩
                    (fun _ _ h => by rw [hdstEq] at h; cases h)
        | _ => simp [hc] at hchk
  | callClosure fnVar =>
      unfold checkStmt at hchk
      cases hf : cs.env fnVar with
      | closure caps isMutCap isOnce consumed =>
          cases consumed with
          | true => simp [hf] at hchk
          | false =>
              simp only [hf, Option.some.injEq] at hchk
              subst hchk
              have hvalid := hsim.closuresValid fnVar caps isMutCap isOnce false hf
              refine ⟨rs.setEnv fnVar (.closure caps isMutCap isOnce isOnce), ?_, ?_⟩
              · simp [execStmt, env_rt_closure hsim hf, hvalid]
              · exact simRel_update_non_owner cs rs hsim fnVar
                  (.closure caps isMutCap isOnce isOnce) (.closure caps isMutCap isOnce isOnce) cs.loans
                  ⟨rfl, rfl, rfl, rfl⟩ (fun _ _ h => by cases h)
                  (fun lo hm _ => hm)
                  ⟨(fun _ _ h => by cases h),
                   (fun c' m' o' u' h s0 hs0 => by
                     cases h; exact hsim.loansMatchClosures fnVar caps isMutCap isOnce false hf s0 hs0)⟩
                  ⟨(fun _ _ h => by cases h),
                   (fun c' m' o' u' h => by cases h; exact hvalid)⟩
                  (fun _ _ h => by rw [hf] at h; cases h)
      | _ => simp [hf] at hchk

-- ---------------------------------------------------------------------------
-- Whole-program safety & control flow (branches + unbounded loops!)

def checkProgram : CheckState → List Stmt → Option CheckState
  | cs, [] => some cs
  | cs, s :: rest =>
      match checkStmt cs s with
      | none => none
      | some cs1 => checkProgram cs1 rest

def execProgram (indices : Nat → IndexFact) : RState → List Stmt → ExecResult
  | rs, [] => .ok rs
  | rs, s :: rest =>
      match execStmt indices rs s with
      | .fault k => .fault k
      | .ok rs1 => execProgram indices rs1 rest

private theorem checkStmt_indices_eq (cs cs' : CheckState) (s : Stmt)
    (h : checkStmt cs s = some cs') : cs'.indices = cs.indices := by
  cases s with
  | alloc v r isLin =>
      simp only [checkStmt] at h
      split at h <;> try cases h
      rfl
  | move src dst =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | drop v =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · cases h; rfl
      · cases h; rfl
      · cases h; rfl
      · cases h; rfl
      · split at h; · cases h
        cases h; rfl
      · cases h
  | consumeLinear v =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | borrow dst owner path isMut range colFields =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | borrowFromView dst src isMut subRange =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | reassignView dst owner path isMut =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · cases h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | readVar v =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h <;> try (cases h; rfl)
      · cases h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | writeOwner v path =>
      simp only [checkStmt] at h
      split at h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | writeView v =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | writeDerefOut localSlot src =>
      cases localSlot with
      | none =>
          simp only [checkStmt] at h
          split at h <;> try (cases h; rfl)
          · cases h
          · split at h; · cases h
            cases h; rfl
      | some slot =>
          simp only [checkStmt] at h
          split at h
          · split at h; · cases h
            cases h; rfl
          · cases h
  | storeView container view =>
      simp only [checkStmt] at h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | loadView dst container =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | tableRemove table =>
      simp only [checkStmt] at h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | columnsPop col dst =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        cases h; rfl
      · cases h
  | makeClosure dst captured isMutCap isOnce =>
      simp only [checkStmt] at h
      split at h; · cases h
      split at h
      · split at h; · cases h
        split at h; · cases h
        cases h; rfl
      · cases h
  | callClosure fnVar =>
      simp only [checkStmt] at h
      split at h
      · cases h; rfl
      · cases h

/-- Whole-program safety: if `checkProgram` accepts, executing from any
    `SimRel`-related runtime state never faults and preserves all invariants
    (including `freedCount r ≤ 1`, `uniqueOwner`, `viewsValid`, `storedValid`). -/
theorem checkProgram_safe (cs cs' : CheckState) (rs : RState) (prog : List Stmt)
    (hsim : SimRel cs rs) (hchk : checkProgram cs prog = some cs') :
    ∃ rs', execProgram cs.indices rs prog = .ok rs' ∧ SimRel cs' rs' := by
  induction prog generalizing cs rs with
  | nil =>
      simp only [checkProgram, Option.some.injEq] at hchk
      subst hchk
      exact ⟨rs, rfl, hsim⟩
  | cons s rest ih =>
      simp only [checkProgram] at hchk
      cases hs : checkStmt cs s with
      | none => simp [hs] at hchk
      | some cs1 =>
          simp only [hs] at hchk
          obtain ⟨rs1, hexec, hsim1⟩ := checkStmt_safe cs cs1 rs s hsim hs
          have hidx : cs1.indices = cs.indices := checkStmt_indices_eq cs cs1 s hs
          obtain ⟨rs', hexec', hsim'⟩ := ih cs1 rs1 hsim1 hchk
          exact ⟨rs', by unfold execProgram; rw [hexec]; rw [← hidx]; exact hexec', hsim'⟩

/-- Every accepted program executed from `init` never frees any region twice. -/
theorem checkProgram_no_double_free (prog : List Stmt) (cs' : CheckState)
    (hchk : checkProgram (initCheck 0) prog = some cs') :
    ∃ rs', execProgram (initCheck 0).indices initRuntime prog = .ok rs' ∧
      ∀ r, (rs'.mem r).freedCount ≤ 1 := by
  obtain ⟨rs', hexec, hsim'⟩ := checkProgram_safe (initCheck 0) cs' initRuntime prog
    (simRel_init 0) hchk
  exact ⟨rs', hexec, hsim'.freedAtMostOne⟩

/-- Branch soundness: if both arms execute safely from the same entry state,
    executing whichever arm the runtime condition selects produces zero faults. -/
theorem checkIf_safe (cs csT csE : CheckState) (rs : RState)
    (cond : Bool) (thenArm elseArm : List Stmt)
    (hsim : SimRel cs rs)
    (hT : checkProgram cs thenArm = some csT)
    (hE : checkProgram cs elseArm = some csE) :
    ∃ rs', execProgram cs.indices rs (if cond then thenArm else elseArm) = .ok rs' ∧
      (SimRel csT rs' ∨ SimRel csE rs') := by
  cases cond with
  | true =>
      obtain ⟨rs', hx, hs⟩ := checkProgram_safe cs csT rs thenArm hsim hT
      exact ⟨rs', hx, Or.inl hs⟩
  | false =>
      obtain ⟨rs', hx, hs⟩ := checkProgram_safe cs csE rs elseArm hsim hE
      exact ⟨rs', hx, Or.inr hs⟩

/-- Unbounded loop soundness: if `body` preserves a checker state invariant `inv`
    (loop back-edge fixed point), executing `body` for ANY `k : Nat` iterations
    never faults and preserves `SimRel inv`. -/
def execLoop (indices : Nat → IndexFact) (body : List Stmt) : Nat → RState → ExecResult
  | 0, rs => .ok rs
  | k + 1, rs =>
      match execProgram indices rs body with
      | .fault f => .fault f
      | .ok rs1 => execLoop indices body k rs1

theorem checkWhile_safe (inv : CheckState) (body : List Stmt)
    (hinv : checkProgram inv body = some inv) :
    ∀ (k : Nat) (rs : RState), SimRel inv rs →
      ∃ rs', execLoop inv.indices body k rs = .ok rs' ∧ SimRel inv rs'
  | 0, rs, hsim => ⟨rs, rfl, hsim⟩
  | k + 1, rs, hsim => by
      obtain ⟨rs1, hx, hsim1⟩ := checkProgram_safe inv inv rs body hsim hinv
      obtain ⟨rs', hx', hsim'⟩ := checkWhile_safe inv body hinv k rs1 hsim1
      exact ⟨rs', by simp [execLoop, hx, hx'], hsim'⟩

/-- Non-vacuous loop-invariant relation: allows a loop body to bump region
    epochs on every iteration (e.g. repeated in-place writes) while keeping
    binding shapes, ownership, linearity, liveness, stored sets, loans,
    parameter boundaries, and index facts unchanged. -/
structure LoopRel (a b : CheckState) : Prop where
  envEq : b.env = a.env
  allocEq : b.allocated = a.allocated
  liveEq : b.live = a.live
  storedEq : b.stored = a.stored
  loansEq : b.loans = a.loans
  paramEq : b.paramRegions = a.paramRegions
  idxEq : b.indices = a.indices

/-- Purely epoch-changing loop bodies (e.g. `writeOwner`, `tableRemove`)
    preserve `LoopRel` across arbitrary starting epochs. -/
theorem checkWriteOwner_loopRel_safe (cs cs' : CheckState) (v : Var) (path : List StaticProj)
    (h : checkStmt cs (.writeOwner v path) = some cs') :
    LoopRel cs cs' := by
  simp only [checkStmt] at h
  split at h
  · split at h; · cases h
    split at h; · cases h
    cases h
    exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  · cases h

theorem checkWriteOwner_epoch_irrel (a b : CheckState) (v : Var) (path : List StaticProj)
    (hr : LoopRel a b) (h : (checkStmt a (.writeOwner v path)).isSome = true) :
    ∃ b', checkStmt b (.writeOwner v path) = some b' ∧ LoopRel a b' := by
  cases ha : checkStmt a (.writeOwner v path) with
  | none => simp [ha] at h
  | some a' =>
      have hra := checkWriteOwner_loopRel_safe a a' v path ha
      simp only [checkStmt] at ha
      cases hv : a.env v with
      | owned r isLin =>
          simp only [hv] at ha
          split at ha; · cases ha
          split at ha; · cases ha
          rename_i hlive hcf
          have hbv : b.env v = .owned r isLin := by rw [hr.envEq]; exact hv
          have hbl : b.live r = a.live r := by rw [hr.liveEq]
          have hbloans : b.loans = a.loans := hr.loansEq
          have hbidx : b.indices = a.indices := hr.idxEq
          refine ⟨b.setEpoch r (bumpEpochFn b.indices (b.epoch r) { path := path }), ?_, ?_⟩
          · simp only [checkStmt, hbv, hbl, hbloans, hbidx, hlive, hcf, Bool.false_eq_true, ↓reduceIte]
          · exact ⟨hr.envEq, hr.allocEq, hr.liveEq, hr.storedEq, hr.loansEq, hr.paramEq, hr.idxEq⟩
      | _ => simp [hv] at ha

/-- Non-vacuous unbounded loop theorem: ANY loop body that writes an owned
    region `v` (bumping `epoch` every iteration — impossible under strict
    `inv = inv` equality!) executes safely for all `k : Nat` iterations. -/
theorem example_while_writeOwner_safe (inv : CheckState) (v : Var) (path : List StaticProj)
    (hstep : (checkStmt inv (.writeOwner v path)).isSome = true) :
    ∀ (k : Nat) (cur : CheckState) (rs : RState),
      LoopRel inv cur → SimRel cur rs →
      ∃ rs', execLoop inv.indices [.writeOwner v path] k rs = .ok rs' ∧
        ∃ cur', LoopRel inv cur' ∧ SimRel cur' rs'
  | 0, cur, rs, hlr, hsim => ⟨rs, rfl, cur, hlr, hsim⟩
  | k + 1, cur, rs, hlr, hsim => by
      obtain ⟨cur1, hchk1, hlr1⟩ := checkWriteOwner_epoch_irrel inv cur v path hlr hstep
      have hprog : checkProgram cur [.writeOwner v path] = some cur1 := by
        simp [checkProgram, hchk1]
      obtain ⟨rs1, hx1, hsim1⟩ := checkProgram_safe cur cur1 rs [.writeOwner v path] hsim hprog
      rw [hlr.idxEq] at hx1
      obtain ⟨rs', hx', cur', hlr', hsim'⟩ :=
        example_while_writeOwner_safe inv v path hstep k cur1 rs1 hlr1 hsim1
      exact ⟨rs', by simp [execLoop, hx1, hx'], cur', hlr', hsim'⟩

/-- Concrete instantiation of `example_while_writeOwner_safe`: allocates `v := 0`,
    then executes `[writeOwner 0 []]` for ANY `k : Nat` iterations with zero faults. -/
theorem concrete_while_writeOwner_all_k (k : Nat) :
    let inv := (((initCheck 0).setEnv 0 (.owned 0 false)).setEpoch 0 (fun _ => 0)).setAlloc 0 true
      |>.setLive 0 true |>.setStored 0 []
    ∃ rs', execLoop inv.indices [.writeOwner 0 []] k
      ((initRuntime.setEnv 0 (.owned 0)).setMem 0 {
        alive := true, epoch := fun _ => 0, freedCount := 0, stored := [] }) = .ok rs' := by
  intro inv
  have hsim0 : SimRel inv ((initRuntime.setEnv 0 (.owned 0)).setMem 0 {
      alive := true, epoch := fun _ => 0, freedCount := 0, stored := [] }) := by
    refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · intro x; by_cases hx : x = 0 <;> simp [inv, hx, CheckState.setEnv, CheckState.setEpoch,
        CheckState.setAlloc, CheckState.setLive, CheckState.setStored, RState.setEnv, RState.setMem,
        bindingMatches, initCheck, initRuntime]
    · intro x q; by_cases hx : x = 0 <;> simp [inv, hx, CheckState.setEnv, CheckState.setEpoch,
        CheckState.setAlloc, CheckState.setLive, CheckState.setStored, RState.setEnv, RState.setMem,
        initCheck, initRuntime, MemObj.dead]
    · intro x; by_cases hx : x = 0 <;> simp [inv, hx, CheckState.setEnv, CheckState.setEpoch,
        CheckState.setAlloc, CheckState.setLive, CheckState.setStored, RState.setEnv, RState.setMem,
        initCheck, initRuntime, MemObj.dead]
    · intro x; by_cases hx : x = 0 <;> simp [inv, hx, CheckState.setEnv, CheckState.setEpoch,
        CheckState.setAlloc, CheckState.setLive, CheckState.setStored, RState.setEnv, RState.setMem,
        initCheck, initRuntime, MemObj.dead]
    · intro x ha; by_cases hx : x = 0
      · subst hx; simp [inv, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
          CheckState.setLive, CheckState.setStored] at ha
      · simp [RState.setEnv, RState.setMem, hx, initRuntime, MemObj.dead]
    · intro x hx; by_cases h0 : x = 0 <;> simp [RState.setEnv, RState.setMem, h0, initRuntime, MemObj.dead] at hx ⊢
    · intro x; by_cases h0 : x = 0 <;> simp [RState.setEnv, RState.setMem, h0, initRuntime, MemObj.dead]
    · intro x _; by_cases h0 : x = 0
      · subst h0; simp [RState.setEnv, RState.setMem] at *
      · simp [RState.setEnv, RState.setMem, h0, initRuntime, MemObj.dead]
    · intro v1 v2 r _ _ h1 h2
      by_cases h10 : v1 = 0 <;> by_cases h20 : v2 = 0
      · subst h10; subst h20; rfl
      · simp [inv, h20, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
          CheckState.setLive, CheckState.setStored, initCheck] at h2
      · simp [inv, h10, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
          CheckState.setLive, CheckState.setStored, initCheck] at h1
      · simp [inv, h10, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
          CheckState.setLive, CheckState.setStored, initCheck] at h1
    · intro v r _ hv
      by_cases hv0 : v = 0
      · subst hv0
        have hr0 : r = 0 := by
          have := hv
          simp [inv, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
            CheckState.setLive, CheckState.setStored] at this
          exact this.1.symm
        subst hr0; simp [RState.setEnv, RState.setMem]
      · simp [inv, hv0, CheckState.setEnv, CheckState.setEpoch, CheckState.setAlloc,
          CheckState.setLive, CheckState.setStored, initCheck] at hv
    · intro v _ _ hv; by_cases hv0 : v = 0 <;> simp [inv, hv0, CheckState.setEnv,
        CheckState.setEpoch, CheckState.setAlloc, CheckState.setLive, CheckState.setStored, initCheck] at hv
    · intro v _ _ _ _ hv; by_cases hv0 : v = 0 <;> simp [inv, hv0, CheckState.setEnv,
        CheckState.setEpoch, CheckState.setAlloc, CheckState.setLive, CheckState.setStored, initCheck] at hv
    · intro v r _ _ _ hs
      by_cases hr0 : r = 0 <;> simp [RState.setEnv, RState.setMem, hr0, initRuntime, MemObj.dead] at hs
    · intro r hs; by_cases hr0 : r = 0 <;> simp [RState.setEnv, RState.setMem, hr0, initRuntime, MemObj.dead] at hs
    · intro v _ _ hv; by_cases hv0 : v = 0 <;> simp [inv, hv0, CheckState.setEnv,
        CheckState.setEpoch, CheckState.setAlloc, CheckState.setLive, CheckState.setStored, initCheck] at hv
    · intro v _ _ _ _ hv; by_cases hv0 : v = 0 <;> simp [inv, hv0, CheckState.setEnv,
        CheckState.setEpoch, CheckState.setAlloc, CheckState.setLive, CheckState.setStored, initCheck] at hv
    · intro r _; by_cases hr0 : r = 0 <;> simp [RState.setEnv, RState.setMem, hr0, initRuntime, MemObj.dead, validSourcesRT]
  have hstep : (checkStmt inv (.writeOwner 0 [])).isSome = true := by decide
  obtain ⟨rs', hx, _⟩ := example_while_writeOwner_safe inv 0 [] hstep k inv _
    ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩ hsim0
  exact ⟨rs', hx⟩

/-- Scope-exit linearity soundness: if `checkScopeExit cs vars = true`,
    no variable in `vars` holds an unconsumed `@linear` resource. -/
theorem checkScopeExit_no_unconsumed_linear (cs : CheckState) (vars : List Var)
    (h : checkScopeExit cs vars = true) (v : Var) (hv : v ∈ vars) (r : Region) :
    cs.env v ≠ .owned r true := by
  intro heq
  have := List.all_eq_true.mp h v hv
  simp [heq] at this

-- ---------------------------------------------------------------------------
-- Explicit exclusivity ("never two writers"), no-UAF, and escape theorems

theorem checkBorrowMut_excludes_overlapping_loan (cs cs' : CheckState)
    (dst owner : Var) (path : List StaticProj) (range : Option BorrowRange)
    (colFields : Option (List Nat)) (r : Region) (isLin : Bool)
    (ho : cs.env owner = .owned r isLin)
    (hchk : checkStmt cs (.borrow dst owner path true range colFields) = some cs') :
    ∀ lo ∈ cs.loans, lo.target = r →
      keysOverlap cs.indices lo.key { path := path, range := range, colFields := colFields } = false := by
  intro lo hm ht
  simp only [checkStmt] at hchk
  split at hchk
  · cases hchk
  · simp only [ho] at hchk
    split at hchk
    · cases hchk
    · cases hcf : anyLoanConflicts cs.indices cs.loans r
          { path := path, range := range, colFields := colFields } true with
      | true => simp [hcf] at hchk
      | false =>
          have hc := anyLoanConflicts_false_all cs.indices cs.loans r _ true hcf lo hm
          simpa [loanConflictsKey, ht] using hc

theorem checkWriteOwner_excludes_overlapping_loan (cs cs' : CheckState)
    (v : Var) (path : List StaticProj) (r : Region) (isLin : Bool)
    (hv : cs.env v = .owned r isLin)
    (hchk : checkStmt cs (.writeOwner v path) = some cs') :
    ∀ lo ∈ cs.loans, lo.target = r →
      keysOverlap cs.indices lo.key { path := path } = false := by
  intro lo hm ht
  simp only [checkStmt, hv] at hchk
  split at hchk
  · cases hchk
  · cases hcf : anyLoanConflicts cs.indices cs.loans r { path := path } true with
    | true => simp [hcf] at hchk
    | false =>
        have hc := anyLoanConflicts_false_all cs.indices cs.loans r _ true hcf lo hm
        simpa [loanConflictsKey, ht] using hc

theorem checkWriteView_excludes_overlapping_other_loan (cs cs' : CheckState)
    (v : Var) (s : Source)
    (hv : cs.env v = .view [s] true)
    (hchk : checkStmt cs (.writeView v) = some cs') :
    ∀ lo ∈ cs.loans, lo.borrower ≠ v → lo.target = s.region →
      keysOverlap cs.indices lo.key s.key = false := by
  intro lo hm hne ht
  simp only [checkStmt] at hchk
  split at hchk
  · cases hchk
  · simp only [hv] at hchk
    cases hcf : anyLoanConflictsExcept cs.indices cs.loans (some v) s.region s.key true with
    | true => simp [hcf] at hchk
    | false =>
        have hc := anyLoanConflictsExcept_false_all cs.indices cs.loans (some v)
          s.region s.key true hcf lo hm (by intro hx; cases hx; exact hne rfl)
        simpa [loanConflictsKey, ht] using hc

theorem checkMakeClosureMut_excludes_overlapping_loan (cs cs' : CheckState)
    (dst cap : Var) (isOnce : Bool) (r : Region) (isLin : Bool)
    (hc : cs.env cap = .owned r isLin)
    (hchk : checkStmt cs (.makeClosure dst cap true isOnce) = some cs') :
    ∀ lo ∈ cs.loans, lo.target = r →
      keysOverlap cs.indices lo.key { path := [] } = false := by
  intro lo hm ht
  simp only [checkStmt] at hchk
  split at hchk
  · cases hchk
  · simp only [hc] at hchk
    split at hchk
    · cases hchk
    · cases hcf : anyLoanConflicts cs.indices cs.loans r { path := [] } true with
      | true => simp [hcf] at hchk
      | false =>
          have ha := anyLoanConflicts_false_all cs.indices cs.loans r _ true hcf lo hm
          simpa [loanConflictsKey, ht] using ha

theorem checkMove_no_loan_on_region (cs cs' : CheckState)
    (src dst : Var) (r : Region) (isLin : Bool)
    (hs : cs.env src = .owned r isLin)
    (hchk : checkStmt cs (.move src dst) = some cs') :
    ∀ lo ∈ cs.loans, lo.target ≠ r := by
  simp only [checkStmt] at hchk
  split at hchk
  · cases hchk
  · simp only [hs] at hchk
    by_cases hbad : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) = true
    · simp [hbad] at hchk
    · have hbadF : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) = false := by
        cases hx : (!cs.live r || !noLoanOnRegion cs.loans r || hasActiveChildLoan cs.loans src) <;> simp_all
      simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
      exact noLoan_ne cs.loans r hbadF.1.2

theorem checkDrop_no_loan_on_region (cs cs' : CheckState)
    (v : Var) (r : Region)
    (hv : cs.env v = .owned r false)
    (hchk : checkStmt cs (.drop v) = some cs') :
    ∀ lo ∈ cs.loans, lo.target ≠ r := by
  simp only [checkStmt] at hchk
  split at hchk
  · cases hchk
  · simp only [hv] at hchk
    by_cases hbad : (!cs.live r || !noLoanOnRegion cs.loans r) = true
    · simp [hbad] at hchk
    · have hbadF : (!cs.live r || !noLoanOnRegion cs.loans r) = false := by
        cases hx : (!cs.live r || !noLoanOnRegion cs.loans r) <;> simp_all
      simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
      exact noLoan_ne cs.loans r hbadF.2

theorem checkTableRemove_no_loan_on_region (cs cs' : CheckState)
    (t : Var) (r : Region) (isLin : Bool)
    (ht : cs.env t = .owned r isLin)
    (hchk : checkStmt cs (.tableRemove t) = some cs') :
    ∀ lo ∈ cs.loans, lo.target ≠ r := by
  simp only [checkStmt, ht] at hchk
  by_cases hbad : (!cs.live r || !noLoanOnRegion cs.loans r) = true
  · simp [hbad] at hchk
  · have hbadF : (!cs.live r || !noLoanOnRegion cs.loans r) = false := by
      cases hx : (!cs.live r || !noLoanOnRegion cs.loans r) <;> simp_all
    simp only [Bool.or_eq_false_iff, Bool.not_eq_false'] at hbadF
    exact noLoan_ne cs.loans r hbadF.2

theorem checkDerefOut_blocks_local_view (cs cs' : CheckState)
    (src : Var) (srcs : List Source) (m : Bool)
    (hs : cs.env src = .view srcs m)
    (hchk : checkStmt cs (.writeDerefOut none src) = some cs') :
    ∀ s ∈ srcs, s.region < cs.paramRegions := by
  intro s hm
  simp only [checkStmt, hs] at hchk
  cases hany : srcs.any (fun x => decide (x.region ≥ cs.paramRegions)) with
  | true => simp [hany] at hchk
  | false =>
      by_cases hge : s.region ≥ cs.paramRegions
      · have ht : srcs.any (fun x => decide (x.region ≥ cs.paramRegions)) = true :=
          List.any_eq_true.mpr ⟨s, hm, by simp [hge]⟩
        rw [hany] at ht; cases ht
      · exact Nat.lt_of_not_ge hge

-- ---------------------------------------------------------------------------
-- Proved Positive & Negative Controls (E05, L02, and Spec §1–§5)

theorem rejects_use_after_move :
    checkProgram (initCheck 0) [.alloc 0 0 false, .move 0 1, .readVar 0] = none := by
  decide

theorem rejects_double_move :
    checkProgram (initCheck 0) [.alloc 0 0 false, .move 0 1, .move 0 2] = none := by
  decide

theorem rejects_borrow_then_move :
    checkProgram (initCheck 0) [.alloc 0 0 false, .borrow 1 0 [] false none none, .move 0 2] = none := by
  decide

theorem rejects_storeView_then_mutate_owner :
    checkProgram (initCheck 0)
      [.alloc 0 0 false, .alloc 1 1 false,
       .borrow 2 0 [] false none none, .storeView 1 2, .drop 2,
       .writeOwner 0 []] = none := by
  decide

theorem rejects_storeView_then_free_owner :
    checkProgram (initCheck 0)
      [.alloc 0 0 false, .alloc 1 1 false,
       .borrow 2 0 [] false none none, .storeView 1 2, .drop 2,
       .drop 0] = none := by
  decide

theorem rejects_storeView_move_container_then_mutate_owner :
    checkProgram (initCheck 0)
      [.alloc 0 0 false, .alloc 1 1 false,
       .borrow 2 0 [] false none none, .storeView 1 2, .drop 2,
       .move 1 3, .writeOwner 0 []] = none := by
  decide

theorem rejects_overlapping_mut_subslice :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true (some { start := some (.const 0), stop := some (.const 3) }) none,
       .borrow 2 0 [] true (some { start := some (.const 2), stop := some (.const 5) }) none] = none := by
  decide

theorem accepts_disjoint_mut_subslice :
    (checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true (some { start := some (.const 0), stop := some (.const 2) }) none,
       .borrow 2 0 [] true (some { start := some (.const 2), stop := some (.const 4) }) none,
       .writeView 1, .writeView 2]).isSome = true := by
  decide

theorem accepts_disjoint_sibling_field_write :
    (checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [.field 0] false none none,
       .writeOwner 0 [.field 1],
       .readVar 1]).isSome = true := by
  decide

theorem rejects_parent_overwrite_with_live_field_view :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [.field 0] false none none,
       .writeOwner 0 []] = none := by
  decide

theorem accepts_disjoint_columns_project :
    (checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none (some [0]),
       .borrow 2 0 [] true none (some [1]),
       .writeView 1, .readVar 2]).isSome = true := by
  decide

theorem rejects_overlapping_columns_project :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none (some [0, 2]),
       .borrow 2 0 [] false none (some [2, 3])] = none := by
  decide

theorem rejects_deref_out_local_escape :
    checkProgram (initCheck 1)
      [.alloc 0 1 false, .borrow 1 0 [] false none none, .writeDerefOut none 1] = none := by
  decide

theorem accepts_deref_out_param_borrow :
    (checkProgram (initCheck 1)
      [.alloc 0 0 false, .borrow 1 0 [] false none none, .writeDerefOut none 1]).isSome = true := by
  decide

theorem rejects_deref_out_local_slot_mutation_after_drop :
    checkProgram (initCheck 1)
      [.alloc 0 1 false, .alloc 2 2 false,
       .borrow 1 0 [] false none none, .writeDerefOut (some 2) 1,
       .drop 1, .writeOwner 0 []] = none := by
  decide

theorem rejects_deref_out_local_slot_free_after_drop :
    checkProgram (initCheck 1)
      [.alloc 0 1 false, .alloc 2 2 false,
       .borrow 1 0 [] false none none, .writeDerefOut (some 2) 1,
       .drop 1, .drop 0] = none := by
  decide

theorem rejects_table_remove_with_live_view :
    checkProgram (initCheck 0)
      [.alloc 0 0 false, .borrow 1 0 [] false none none, .tableRemove 0] = none := by
  decide

theorem rejects_columns_pop_self_alias :
    checkProgram (initCheck 0) [.alloc 0 0 false, .columnsPop 0 0] = none := by
  decide

theorem accepts_reborrow_then_parent_after_drop :
    (checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none none,
       .borrowFromView 2 1 true none,
       .readVar 2,
       .drop 2,
       .writeView 1]).isSome = true := by
  decide

theorem rejects_parent_read_while_reborrowed :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none none,
       .borrowFromView 2 1 true none,
       .readVar 1] = none := by
  decide

theorem rejects_two_simultaneous_reborrows :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none none,
       .borrowFromView 2 1 true none,
       .borrowFromView 3 1 true none] = none := by
  decide

theorem rejects_parent_write_while_reborrowed :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .borrow 1 0 [] true none none,
       .borrowFromView 2 1 true none,
       .writeView 1] = none := by
  decide

theorem rejects_linear_implicit_drop :
    checkProgram (initCheck 0) [.alloc 0 0 true, .drop 0] = none := by
  decide

theorem accepts_linear_explicit_consume :
    (checkProgram (initCheck 0) [.alloc 0 0 true, .consumeLinear 0]).isSome = true := by
  decide

theorem rejects_linear_scope_exit :
    match checkProgram (initCheck 0) [.alloc 0 0 true] with
    | some cs => checkScopeExit cs [0] = false
    | none => False := by
  rfl

theorem rejects_fnOnce_double_call :
    checkProgram (initCheck 0)
      [.alloc 0 0 false, .makeClosure 1 0 false true, .callClosure 1, .callClosure 1] = none := by
  decide

theorem rejects_overlapping_mut_closure :
    checkProgram (initCheck 0)
      [.alloc 0 0 false,
       .makeClosure 1 0 true false,
       .makeClosure 2 0 true false] = none := by
  decide

end Slime.Ownership.Safety
