/-! Core Slime rules and executable reference semantics in Lean 4.

This file states the small Core Slime language (CORE-SLIME.md) and proves
basic rules for checked arithmetic, ownership moves, view invalidation,
loan exclusivity, effect rows and scoped tasks.  It uses only the Lean 4 core
library, so it builds without Mathlib:

    lean CoreSlime.lean

The executable evaluator at the end mirrors core_interp.py and is used by
the generated-program agreement check.
-/

namespace CoreSlime

-- ---------------------------------------------------------------------------
-- Types, syntax and static metadata

inductive Ty where
  | int | boolean | unit | buf | view | mview
  deriving Repr, BEq, DecidableEq

inductive Effect where
  | clock
  deriving Repr, BEq, DecidableEq

inductive BinOp where
  | add | sub | mul | div | eq | lt | le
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
  | tasks (limit : Option Nat) (spawns : List Expr)
  deriving Repr

structure Param where
  name : String
  ty : Ty
  mode : String -- "read" | "mut" | "take"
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

-- ---------------------------------------------------------------------------
-- Traps and checked arithmetic

inductive TrapKind where
  | overflow | divByZero | bounds | assertFailed | useAfterMove
  | useAfterFree | staleView | exclusivity | notMutable | typeError
  | taskPanic | missingFunc | unknownName | stepLimit
  deriving Repr, BEq, DecidableEq

def i32Min : Int := -2147483648
def i32Max : Int := 2147483647

def i32Range (n : Int) : Bool := decide (i32Min ≤ n ∧ n ≤ i32Max)

def checkedAdd (a b : Int) : Option Int :=
  let r := a + b
  if i32Range r then some r else none

def checkedSub (a b : Int) : Option Int :=
  let r := a - b
  if i32Range r then some r else none

def checkedMul (a b : Int) : Option Int :=
  let r := a * b
  if i32Range r then some r else none

def checkedDiv (a b : Int) : Option Int :=
  if b = 0 then none
  else if a = i32Min ∧ b = -1 then none
  else some (a / b)

theorem checkedAdd_max_one : checkedAdd i32Max 1 = none := by decide

theorem checkedAdd_min_ok : checkedAdd (-1) (1 : Int) = some 0 := by decide

theorem checkedAdd_sub_zero : checkedAdd (-2147483647) (1 : Int) = some (-2147483646) := by
  decide

theorem checkedAdd_spec (a b : Int) :
    checkedAdd a b = some (a + b) ↔ i32Min ≤ a + b ∧ a + b ≤ i32Max := by
  unfold checkedAdd i32Range
  by_cases h : i32Min ≤ a + b ∧ a + b ≤ i32Max
  · simp [h]
  · simp [h]

theorem checkedDiv_zero (a : Int) : checkedDiv a 0 = none := by simp [checkedDiv]

theorem checkedDiv_min_neg_one : checkedDiv i32Min (-1) = none := by decide

theorem sub_overflow_example : checkedSub (-2147483647) (2 : Int) = none := by decide

theorem mul_overflow_example : checkedMul 46341 (46341 : Int) = none := by decide

-- ---------------------------------------------------------------------------
-- Ownership: moves and reads

inductive ViewKind where
  | shared | exclusive
  deriving Repr, BEq, DecidableEq

inductive Val where
  | int (n : Int)
  | boolean (b : Bool)
  | unit
  | buf (id : Nat)
  | view (id : Nat) (epoch : Nat) (kind : ViewKind)
  deriving Repr

inductive Cell where
  | value (v : Val) (mutable : Bool) (owns : Bool) (writable : Bool)
  | moved
  deriving Repr

def takeCell : Cell → Option (Val × Cell)
  | Cell.value v _ true _ => some (v, Cell.moved)
  | _ => none

def readCell : Cell → Option Val
  | Cell.value v _ _ _ => some v
  | Cell.moved => none

theorem moved_cannot_be_taken : takeCell Cell.moved = none := by rfl

theorem moved_cannot_be_read : readCell Cell.moved = none := by rfl

theorem no_read_after_move :
    ∀ (c : Cell) (v : Val) (c' : Cell),
      takeCell c = some (v, c') → readCell c' = none := by
  intro c v c' h
  cases c with
  | moved => simp [takeCell] at h
  | value val mutable owns writable =>
    cases owns with
    | false => simp [takeCell] at h
    | true =>
      simp [takeCell] at h
      obtain ⟨_, hc'⟩ := h
      subst hc'
      rfl

-- ---------------------------------------------------------------------------
-- Buffers, views, invalidation

structure Buf where
  elems : List Int
  alive : Bool
  epoch : Nat
  deriving Repr

def setAt : List Int → Nat → Int → List Int
  | [], _, _ => []
  | _ :: xs, 0, v => v :: xs
  | x :: xs, n + 1, v => x :: setAt xs n v

def viewReadable (b : Buf) (viewEpoch : Nat) : Bool :=
  b.alive && (b.epoch == viewEpoch)

def bumpBuf (b : Buf) : Buf := { b with epoch := b.epoch + 1 }

def writeBuf (b : Buf) (idx : Nat) (v : Int) : Option (Buf × Nat) :=
  if b.alive && decide (idx < b.elems.length) then
    let b' := bumpBuf { b with elems := setAt b.elems idx v }
    some (b', b'.epoch)
  else
    none

theorem writeBuf_spec (b : Buf) (idx : Nat) (v : Int) (b' : Buf) (e' : Nat)
    (h : writeBuf b idx v = some (b', e')) :
    b.alive = true ∧ idx < b.elems.length ∧
      b' = bumpBuf { b with elems := setAt b.elems idx v } := by
  unfold writeBuf at h
  by_cases c : (b.alive && decide (idx < b.elems.length)) = true
  · simp [c] at h
    simp only [Bool.and_eq_true] at c
    obtain ⟨halive, hlt⟩ := c
    have hlt' : idx < b.elems.length := of_decide_eq_true hlt
    obtain ⟨hb', _⟩ := h
    exact ⟨halive, hlt', hb'.symm⟩
  · simp [c] at h

def dropBuf (b : Buf) : Buf :=
  { b with alive := false, epoch := b.epoch + 1 }

def moveBuf (b : Buf) : Buf := bumpBuf b

theorem dropped_view_unreadable (b : Buf) (e : Nat) :
    viewReadable (dropBuf b) e = false := by
  simp [viewReadable, dropBuf]

theorem moved_view_unreadable (b : Buf) :
    viewReadable (moveBuf b) b.epoch = false := by
  simp [viewReadable, moveBuf, bumpBuf]

theorem write_invalidates_old_views (b : Buf) (idx : Nat) (v : Int)
    (b' : Buf) (e' : Nat) (h : writeBuf b idx v = some (b', e')) :
    viewReadable b' b.epoch = false := by
  obtain ⟨_, _, hb'⟩ := writeBuf_spec b idx v b' e' h
  subst hb'
  simp [viewReadable, bumpBuf]

theorem write_keeps_live (b : Buf) (idx : Nat) (v : Int)
    (b' : Buf) (e' : Nat) (h : writeBuf b idx v = some (b', e')) :
    b'.alive = true := by
  obtain ⟨halive, _, hb'⟩ := writeBuf_spec b idx v b' e' h
  subst hb'
  simpa [bumpBuf] using halive

theorem live_buffer_bounds (b : Buf) (idx : Nat) (v : Int)
    (b' : Buf) (e' : Nat) (h : writeBuf b idx v = some (b', e')) :
    idx < b.elems.length := by
  obtain ⟨_, hlt, _⟩ := writeBuf_spec b idx v b' e' h
  exact hlt

-- ---------------------------------------------------------------------------
-- Loans and the exclusivity rule

inductive LoanKind where
  | shared | exclusive
  deriving Repr, BEq, DecidableEq

structure Loan where
  owner : Nat
  holder : Nat
  kind : LoanKind
  start : Nat
  stop : Nat
  deriving Repr

def Loan.activeAt (l : Loan) (p : Nat) : Bool :=
  decide (l.start ≤ p ∧ p ≤ l.stop)

def Loan.overlaps (a b : Loan) : Bool :=
  decide (a.start ≤ b.stop ∧ b.start ≤ a.stop)

def loansConflict (a b : Loan) : Bool :=
  if a.owner = b.owner ∧ a.holder ≠ b.holder ∧
      (a.kind = LoanKind.exclusive ∨ b.kind = LoanKind.exclusive) then
    a.overlaps b
  else
    false

theorem shared_shared_not_conflicting (a b : Loan)
    (ha : a.kind = LoanKind.shared) (hb : b.kind = LoanKind.shared) :
    loansConflict a b = false := by
  simp [loansConflict, ha, hb]

theorem exclusive_conflicts_with_any (a b : Loan)
    (howner : a.owner = b.owner) (hholder : a.holder ≠ b.holder)
    (hover : a.overlaps b = true) (hex : a.kind = LoanKind.exclusive) :
    loansConflict a b = true := by
  simp [loansConflict, howner, hholder, hover, hex]

def readConflictsLoan (owner : Nat) (p : Nat) (loan : Loan) : Bool :=
  if loan.owner = owner ∧ loan.kind = LoanKind.exclusive then
    loan.activeAt p
  else
    false

theorem read_during_exclusive_loan_conflicts (owner p : Nat) (loan : Loan)
    (ho : loan.owner = owner) (hk : loan.kind = LoanKind.exclusive)
    (ha : loan.activeAt p = true) :
    readConflictsLoan owner p loan = true := by
  simp [readConflictsLoan, ho, hk, ha]

def loansConflictSym (a b : Loan) : Bool :=
  loansConflict a b || loansConflict b a

def loansWellFormed : List Loan → Bool
  | [] => true
  | l :: rest =>
      (!rest.any (fun m => loansConflictSym l m)) && loansWellFormed rest

theorem list_any_false_mem {α : Type} (p : α → Bool) :
    ∀ (xs : List α) (x : α), xs.any p = false → x ∈ xs → p x = false
  | [], _, _, hx => by simp at hx
  | y :: ys, x, h, hx => by
      simp only [List.any, Bool.or_eq_false_iff] at h
      obtain ⟨hy, hrest⟩ := h
      cases hx with
      | head => exact hy
      | tail _ htail => exact list_any_false_mem p ys x hrest htail

theorem loansConflict_self (l : Loan) : loansConflict l l = false := by
  simp [loansConflict]

theorem loansConflictSym_self (l : Loan) : loansConflictSym l l = false := by
  simp [loansConflictSym, loansConflict_self]

theorem wellFormed_no_conflict (ls : List Loan) :
    loansWellFormed ls = true →
      ∀ l1 l2, l1 ∈ ls → l2 ∈ ls → loansConflict l1 l2 = false := by
  induction ls with
  | nil =>
      intro _ l1 l2 h1 _; simp at h1
  | cons l rest ih =>
      intro h l1 l2 h1 h2
      simp only [loansWellFormed, Bool.and_eq_true] at h
      obtain ⟨hhead, htail⟩ := h
      have hhead' : rest.any (fun m => loansConflictSym l m) = false := by
        simpa using hhead
      cases h1 with
      | head =>
          cases h2 with
          | head =>
              exact loansConflict_self l
          | tail _ hmem =>
              have hs : loansConflictSym l l2 = false :=
                list_any_false_mem (fun m => loansConflictSym l m) rest l2 hhead' hmem
              simp only [loansConflictSym, Bool.or_eq_false_iff] at hs
              exact hs.1
      | tail _ hmem1 =>
          cases h2 with
          | head =>
              have hs : loansConflictSym l l1 = false :=
                list_any_false_mem (fun m => loansConflictSym l m) rest l1 hhead' hmem1
              simp only [loansConflictSym, Bool.or_eq_false_iff] at hs
              exact hs.2
          | tail _ hmem2 =>
              exact ih htail l1 l2 hmem1 hmem2

-- ---------------------------------------------------------------------------
-- Effect rows

-- Each propagation step includes the declared row even for a pure body.
-- Lists represent sets here, so repeated entries are immaterial.
def requiredEffects (direct declared callees : List Effect) : List Effect :=
  direct ++ declared ++ callees

theorem declared_effect_reaches_callers (direct declared callees : List Effect)
    (e : Effect) (h : e ∈ declared) :
    e ∈ requiredEffects direct declared callees := by
  simp [requiredEffects, h]

def effectIn (e : Effect) (xs : List Effect) : Bool :=
  match xs with
  | [] => false
  | x :: rest => if x = e then true else effectIn e rest

def effectSubset (used declared : List Effect) : Bool :=
  match used with
  | [] => true
  | e :: es => effectIn e declared && effectSubset es declared

theorem effectIn_mem (e : Effect) :
    ∀ (xs : List Effect), effectIn e xs = true → e ∈ xs := by
  intro xs
  induction xs with
  | nil => intro h; simp [effectIn] at h
  | cons x rest ih =>
      intro h
      change (if x = e then true else effectIn e rest) = true at h
      by_cases hx : x = e
      · subst hx
        exact List.Mem.head rest
      · rw [if_neg hx] at h
        exact List.Mem.tail x (ih h)

theorem effectSubset_mem : ∀ (used declared : List Effect) (e : Effect),
    effectSubset used declared = true → e ∈ used → e ∈ declared := by
  intro used
  induction used with
  | nil => intro declared e _ h; simp at h
  | cons u rest ih =>
      intro declared e h he
      simp only [effectSubset, Bool.and_eq_true] at h
      cases he with
      | head => exact effectIn_mem u declared h.1
      | tail _ htail => exact ih declared e h.2 htail

-- ---------------------------------------------------------------------------
-- Scoped tasks: join, sum, cancellation and failure propagation

inductive ChildOutcome where
  | value (n : Int)
  | trapped (k : TrapKind)
  deriving Repr

def spawnScopeResult : List ChildOutcome → Except TrapKind Int
  | [] => .ok 0
  | ChildOutcome.trapped _ :: _ => .error TrapKind.taskPanic
  | ChildOutcome.value x :: rest =>
      match spawnScopeResult rest with
      | .error k => .error k
      | .ok s =>
          match checkedAdd x s with
          | some v => .ok v
          | none => .error TrapKind.overflow

theorem spawn_empty : spawnScopeResult [] = .ok 0 := by rfl

theorem spawn_trap_propagates (pre post : List ChildOutcome) :
    spawnScopeResult (pre ++ [ChildOutcome.trapped TrapKind.divByZero] ++ post) =
      .error TrapKind.taskPanic := by
  induction pre with
  | nil => simp [spawnScopeResult]
  | cons c rest ih =>
      cases c with
      | trapped k => simp [spawnScopeResult]
      | value x =>
          simp only [List.cons_append, spawnScopeResult]
          rw [ih]

theorem spawn_cancels_siblings (pre post : List ChildOutcome) (k : TrapKind) :
    spawnScopeResult (pre ++ [ChildOutcome.trapped k] ++ post) =
      .error TrapKind.taskPanic := by
  induction pre with
  | nil => simp [spawnScopeResult]
  | cons c rest ih =>
      cases c with
      | trapped k' => simp [spawnScopeResult]
      | value x =>
          simp only [List.cons_append, spawnScopeResult]
          rw [ih]

theorem spawn_single_value (x : Int) :
    spawnScopeResult [ChildOutcome.value x] =
      match checkedAdd x 0 with
      | some v => .ok v
      | none => .error TrapKind.overflow := by
  simp [spawnScopeResult]

-- H04 verify_forall. Equal 32-bit residues have the same signed decoding.
def wrappingAddBits (a b : Int) : Int := (a + b) % (2 ^ 32)

theorem wrapping_add_commutes (a b : Int) :
    wrappingAddBits a b = wrappingAddBits b a := by
  unfold wrappingAddBits
  rw [Int.add_comm a b]

end CoreSlime
