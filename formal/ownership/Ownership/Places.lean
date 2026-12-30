/-!
# Ownership.Places — Place paths, range loans, column masks, move states, and drops

Matches Slime's L02 MIR borrow checker (`crates/slime-mir/src/borrow/mod.rs`,
`move_states.rs`, `drops.rs`, and `checks.rs`):
- `StaticProj` and `pathsOverlap` with conservative dynamic `indexLocal` resolution.
- `BorrowRange` and `rangesOverlap` with symbolic local bounds and `composeBorrowRange`.
- `colFieldsOverlap` for disjoint `columns<T>.project(...)` views.
- `MoveState` lattice and exact equivalence with L02's 2-bit bitplane formula.
- Partial-move live/diff drop sets proving disjointness from moved paths and
  exact single-drop coverage of unmoved leaf fields.

Zero `sorry`, zero `admit`, zero custom axioms, zero `partial`, zero `unsafe`.
-/

namespace Slime.Ownership

-- ---------------------------------------------------------------------------
-- Static and concrete projection paths (mirrors borrow/mod.rs:33-95)

inductive StaticProj where
  | field (i : Nat)
  | downcast (v : Nat)
  | element (i : Nat)
  | indexLocal (localId : Nat)
  deriving Repr, BEq, DecidableEq

inductive ConcreteProj where
  | field (i : Nat)
  | downcast (v : Nat)
  | element (i : Nat)
  deriving Repr, BEq, DecidableEq

inductive IndexFact where
  | unseen
  | constant (n : Nat)
  | dynamic
  deriving Repr, BEq, DecidableEq

def resolveProj (indices : Nat → IndexFact) : StaticProj → StaticProj
  | .indexLocal l =>
      match indices l with
      | .constant n => .element n
      | _ => .indexLocal l
  | p => p

def projOverlap (indices : Nat → IndexFact) (a b : StaticProj) : Bool :=
  match resolveProj indices a, resolveProj indices b with
  | .indexLocal _, _ => true
  | _, .indexLocal _ => true
  | x, y => x == y

def pathsOverlap (indices : Nat → IndexFact) : List StaticProj → List StaticProj → Bool
  | [], _ => true
  | _, [] => true
  | a :: as, b :: bs => projOverlap indices a b && pathsOverlap indices as bs

def concreteOfStatic (val : Nat → Nat) : StaticProj → ConcreteProj
  | .field i => .field i
  | .downcast v => .downcast v
  | .element i => .element i
  | .indexLocal l => .element (val l)

def concretePath (val : Nat → Nat) (p : List StaticProj) : List ConcreteProj :=
  p.map (concreteOfStatic val)

def concretePathsOverlap : List ConcreteProj → List ConcreteProj → Bool
  | [], _ => true
  | _, [] => true
  | a :: as, b :: bs => (a == b) && concretePathsOverlap as bs

/-- An `IndexFact` environment is sound with respect to a runtime valuation `val`. -/
def IndexFactsSound (indices : Nat → IndexFact) (val : Nat → Nat) : Prop :=
  ∀ l n, indices l = .constant n → val l = n

theorem projOverlap_refl (indices : Nat → IndexFact) (a : StaticProj) :
    projOverlap indices a a = true := by
  unfold projOverlap
  cases resolveProj indices a <;> simp [BEq.beq, instBEqStaticProj.beq]

theorem projOverlap_symm (indices : Nat → IndexFact) (a b : StaticProj) :
    projOverlap indices a b = projOverlap indices b a := by
  unfold projOverlap
  cases resolveProj indices a <;> cases resolveProj indices b <;>
    simp only [BEq.beq, instBEqStaticProj.beq] <;>
    try rfl
  all_goals simp [eq_comm]

theorem pathsOverlap_refl (indices : Nat → IndexFact) :
    ∀ p : List StaticProj, pathsOverlap indices p p = true
  | [] => rfl
  | a :: as => by
      simp [pathsOverlap, projOverlap_refl, pathsOverlap_refl indices as]

theorem pathsOverlap_symm (indices : Nat → IndexFact) :
    ∀ a b : List StaticProj, pathsOverlap indices a b = pathsOverlap indices b a
  | [], [] => rfl
  | [], _ :: _ => rfl
  | _ :: _, [] => rfl
  | a :: as, b :: bs => by
      simp [pathsOverlap, projOverlap_symm indices a b, pathsOverlap_symm indices as bs]

theorem resolveProj_sound (indices : Nat → IndexFact) (val : Nat → Nat)
    (hs : IndexFactsSound indices val) (p : StaticProj) :
    ∀ q, resolveProj indices p = q →
      (match q with
       | .indexLocal _ => True
       | _ => concreteOfStatic val p = concreteOfStatic val q) := by
  intro q hq
  cases p with
  | field i => cases hq; rfl
  | downcast v => cases hq; rfl
  | element i => cases hq; rfl
  | indexLocal l =>
      unfold resolveProj at hq
      dsimp only at hq
      cases hf : indices l with
      | unseen =>
          rw [hf] at hq; cases hq; trivial
      | dynamic =>
          rw [hf] at hq; cases hq; trivial
      | constant n =>
          rw [hf] at hq; cases hq
          have hv := hs l n hf
          simp [concreteOfStatic, hv]

theorem concreteOfStatic_eq_implies_projOverlap
    (indices : Nat → IndexFact) (val : Nat → Nat)
    (hs : IndexFactsSound indices val) (a b : StaticProj)
    (heq : concreteOfStatic val a = concreteOfStatic val b) :
    projOverlap indices a b = true := by
  unfold projOverlap
  have ha := resolveProj_sound indices val hs a (resolveProj indices a) rfl
  have hb := resolveProj_sound indices val hs b (resolveProj indices b) rfl
  cases hra : resolveProj indices a with
  | indexLocal _ => simp
  | field i =>
      cases hrb : resolveProj indices b with
      | indexLocal _ => simp
      | field j =>
          rw [hra] at ha; rw [hrb] at hb
          rw [ha, hb] at heq
          cases heq; simp [BEq.beq, instBEqStaticProj.beq]
      | downcast _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq
      | element _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq
  | downcast v =>
      cases hrb : resolveProj indices b with
      | indexLocal _ => simp
      | downcast w =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq; simp [BEq.beq, instBEqStaticProj.beq]
      | field _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq
      | element _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq
  | element i =>
      cases hrb : resolveProj indices b with
      | indexLocal _ => simp
      | element j =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq; simp [BEq.beq, instBEqStaticProj.beq]
      | field _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq
      | downcast _ =>
          rw [hra] at ha; rw [hrb] at hb; rw [ha, hb] at heq; cases heq

/-- Soundness of L02's `loan_paths_overlap`: if two concrete resolved paths
    overlap, the static path check must report overlap. -/
theorem concrete_overlap_implies_pathsOverlap
    (indices : Nat → IndexFact) (val : Nat → Nat)
    (hs : IndexFactsSound indices val) :
    ∀ a b : List StaticProj,
      concretePathsOverlap (concretePath val a) (concretePath val b) = true →
      pathsOverlap indices a b = true
  | [], _, _ => rfl
  | _ :: _, [], _ => rfl
  | a :: as, b :: bs, h => by
      simp only [concretePath, List.map_cons, concretePathsOverlap, Bool.and_eq_true] at h
      have heq : concreteOfStatic val a = concreteOfStatic val b := by
        cases h1 : concreteOfStatic val a <;> cases h2 : concreteOfStatic val b <;>
          simp [h1, h2, BEq.beq, instBEqConcreteProj.beq] at h ⊢
        all_goals exact h.1
      simp only [pathsOverlap, Bool.and_eq_true]
      exact ⟨concreteOfStatic_eq_implies_projOverlap indices val hs a b heq,
             concrete_overlap_implies_pathsOverlap indices val hs as bs h.2⟩

theorem distinct_fields_disjoint (indices : Nat → IndexFact) (i j : Nat) (h : i ≠ j) :
    pathsOverlap indices [.field i] [.field j] = false := by
  simp [pathsOverlap, projOverlap, resolveProj, BEq.beq, instBEqStaticProj.beq, h]

theorem distinct_elements_disjoint (indices : Nat → IndexFact) (i j : Nat) (h : i ≠ j) :
    pathsOverlap indices [.element i] [.element j] = false := by
  simp [pathsOverlap, projOverlap, resolveProj, BEq.beq, instBEqStaticProj.beq, h]

theorem parent_child_overlap (indices : Nat → IndexFact) (p : List StaticProj)
    (c : StaticProj) :
    pathsOverlap indices p (p ++ [c]) = true := by
  induction p with
  | nil => rfl
  | cons a as ih =>
      simp [pathsOverlap, projOverlap_refl, ih]

-- ---------------------------------------------------------------------------
-- Half-open BorrowRange overlap and composition (mirrors mod.rs:149-181, checks.rs:212-228)

inductive BoundVal where
  | const (n : Nat)
  | localVar (localId : Nat)
  deriving Repr, BEq, DecidableEq

structure BorrowRange where
  start : Option BoundVal
  stop : Option BoundVal
  deriving Repr, BEq, DecidableEq

def BoundVal.eval (val : Nat → Nat) : BoundVal → Nat
  | .const n => n
  | .localVar l => val l

/-- `i ∈ [r.start, r.stop)` under concrete valuation `val`. -/
def inBorrowRange (val : Nat → Nat) (r : BorrowRange) (i : Nat) : Prop :=
  (match r.start with
   | none => True
   | some b => b.eval val ≤ i) ∧
  (match r.stop with
   | none => True
   | some b => i < b.eval val)

def rangeEmpty (r : BorrowRange) : Bool :=
  match r.start, r.stop with
  | some (.const a), some (.const b) => decide (a = b)
  | some (.localVar a), some (.localVar b) => decide (a = b)
  | _, _ => false

def rangePrecedes (hi lo : Option BoundVal) : Bool :=
  match hi, lo with
  | some (.const a), some (.const b) => decide (a ≤ b)
  | some (.localVar a), some (.localVar b) => decide (a = b)
  | _, _ => false

/-- Exact mirror of L02 `BorrowRange::overlaps`. -/
def rangesOverlap (a b : BorrowRange) : Bool :=
  !(rangeEmpty a || rangeEmpty b || rangePrecedes a.stop b.start || rangePrecedes b.stop a.start)

def optRangesOverlap : Option BorrowRange → Option BorrowRange → Bool
  | some ra, some rb => rangesOverlap ra rb
  | _, _ => true

/-- Note: L02's `empty` uses `a == b` for `Const(a), Const(b)`. An inverted
    range `a > b` also has no member `i` with `a ≤ i ∧ i < b`. -/
theorem rangeEmpty_no_member (val : Nat → Nat) (r : BorrowRange) (i : Nat)
    (he : rangeEmpty r = true) (hm : inBorrowRange val r i) : False := by
  unfold rangeEmpty at he
  unfold inBorrowRange at hm
  cases hs : r.start with
  | none => simp [hs] at he
  | some bs =>
      cases ht : r.stop with
      | none => simp [hs, ht] at he
      | some bt =>
          simp only [hs, ht] at he hm
          cases bs <;> cases bt <;> simp at he
          · subst he
            simp only [BoundVal.eval] at hm
            omega
          · subst he
            simp only [BoundVal.eval] at hm
            omega

theorem rangePrecedes_disjoint (val : Nat → Nat) (r1 r2 : BorrowRange) (i : Nat)
    (hp : rangePrecedes r1.stop r2.start = true)
    (hm1 : inBorrowRange val r1 i) (hm2 : inBorrowRange val r2 i) : False := by
  unfold rangePrecedes at hp
  unfold inBorrowRange at hm1 hm2
  cases ht : r1.stop with
  | none => simp [ht] at hp
  | some bt =>
      cases hs : r2.start with
      | none => simp [ht, hs] at hp
      | some bs =>
          simp only [ht, hs] at hp hm1 hm2
          cases bt <;> cases bs <;> simp at hp
          · simp only [BoundVal.eval] at hm1 hm2
            omega
          · subst hp
            simp only [BoundVal.eval] at hm1 hm2
            omega

/-- Soundness of L02 `BorrowRange::overlaps`: if any concrete index `i` lies
    in both half-open ranges under any valuation `val`, `rangesOverlap` is `true`. -/
theorem mem_both_implies_rangesOverlap (val : Nat → Nat) (a b : BorrowRange) (i : Nat)
    (ha : inBorrowRange val a i) (hb : inBorrowRange val b i) :
    rangesOverlap a b = true := by
  unfold rangesOverlap
  have h1 : rangeEmpty a = false := by
    cases h : rangeEmpty a with
    | false => rfl
    | true => exact (rangeEmpty_no_member val a i h ha).elim
  have h2 : rangeEmpty b = false := by
    cases h : rangeEmpty b with
    | false => rfl
    | true => exact (rangeEmpty_no_member val b i h hb).elim
  have h3 : rangePrecedes a.stop b.start = false := by
    cases h : rangePrecedes a.stop b.start with
    | false => rfl
    | true => exact (rangePrecedes_disjoint val a b i h ha hb).elim
  have h4 : rangePrecedes b.stop a.start = false := by
    cases h : rangePrecedes b.stop a.start with
    | false => rfl
    | true => exact (rangePrecedes_disjoint val b a i h hb ha).elim
  simp [h1, h2, h3, h4]

theorem rangesOverlap_symm (a b : BorrowRange) :
    rangesOverlap a b = rangesOverlap b a := by
  unfold rangesOverlap
  cases rangeEmpty a <;> cases rangeEmpty b <;>
    cases rangePrecedes a.stop b.start <;> cases rangePrecedes b.stop a.start <;> rfl

theorem disjoint_const_ranges :
    rangesOverlap
      { start := some (.const 0), stop := some (.const 2) }
      { start := some (.const 2), stop := some (.const 5) } = false := by
  decide

theorem overlapping_const_ranges :
    rangesOverlap
      { start := some (.const 0), stop := some (.const 3) }
      { start := some (.const 2), stop := some (.const 5) } = true := by
  decide

/-- Mirror of L02 `compose_borrow_range` (`checks.rs:212-228`) over `Nat`. -/
def composeBorrowRange (parent : Option BorrowRange) (sub : BorrowRange) : Option BorrowRange :=
  match parent with
  | none => some sub
  | some p =>
      match p.start with
      | some (.const base) =>
          let s := match sub.start with
            | some (.const off) => some (.const (base + off))
            | _ => some (.const base)
          let e := match sub.stop with
            | some (.const off) => some (.const (base + off))
            | _ => p.stop
          some { start := s, stop := e }
      | _ => some p

/-- Soundness of nested subslice range composition (L02 Round 2 defect #1). -/
theorem composeBorrowRange_sound (val : Nat → Nat)
    (parent : Option BorrowRange) (sub : BorrowRange) (i j : Nat)
    (hp : match parent with
          | none => i = j
          | some p => inBorrowRange val p i ∧
              (match p.start with | some b => i = b.eval val + j | none => i = j))
    (hsub : inBorrowRange val sub j) :
    match composeBorrowRange parent sub with
    | none => True
    | some r => inBorrowRange val r i := by
  cases parent with
  | none =>
      simp only [composeBorrowRange]
      subst hp
      exact hsub
  | some p =>
      simp only [composeBorrowRange]
      cases hps : p.start with
      | none =>
          simp only [hps] at hp
          exact hp.1
      | some bv =>
          cases bv with
          | localVar l =>
              simp only [hps] at hp
              exact hp.1
          | const base =>
              simp only [hps, BoundVal.eval] at hp
              obtain ⟨⟨_, hstop⟩, hi⟩ := hp
              unfold inBorrowRange
              refine ⟨?_, ?_⟩
              · cases hss : sub.start with
                | none => simp [BoundVal.eval]; omega
                | some sb =>
                    cases sb with
                    | localVar _ => simp [BoundVal.eval]; omega
                    | const off =>
                        simp only [hss, inBorrowRange, BoundVal.eval] at hsub
                        simp [BoundVal.eval]; omega
              · cases hse : sub.stop with
                | none => exact hstop
                | some sb =>
                    cases sb with
                    | localVar _ => exact hstop
                    | const off =>
                        simp only [hse, inBorrowRange, BoundVal.eval] at hsub
                        simp [BoundVal.eval]; omega

-- ---------------------------------------------------------------------------
-- Column field projection masks (mirrors mod.rs:183-188)

def colFieldsOverlap : Option (List Nat) → Option (List Nat) → Bool
  | some xs, some ys => xs.any (fun x => ys.contains x)
  | _, _ => true

theorem colFieldsOverlap_symm (a b : Option (List Nat)) :
    colFieldsOverlap a b = colFieldsOverlap b a := by
  cases a with
  | none => cases b <;> rfl
  | some xs =>
      cases b with
      | none => rfl
      | some ys =>
          change xs.any (fun x => ys.contains x) = ys.any (fun x => xs.contains x)
          by_cases h : ∃ x, x ∈ xs ∧ x ∈ ys
          · have h1 : xs.any (fun x => ys.contains x) = true := by
              rw [List.any_eq_true]
              rcases h with ⟨x, hxs, hys⟩
              exact ⟨x, hxs, List.contains_iff_mem.mpr hys⟩
            have h2 : ys.any (fun x => xs.contains x) = true := by
              rw [List.any_eq_true]
              rcases h with ⟨x, hxs, hys⟩
              exact ⟨x, hys, List.contains_iff_mem.mpr hxs⟩
            rw [h1, h2]
          · have h1 : xs.any (fun x => ys.contains x) = false := by
              cases hb : xs.any (fun x => ys.contains x) with
              | false => rfl
              | true =>
                  rw [List.any_eq_true] at hb
                  rcases hb with ⟨x, hxs, hys⟩
                  exact (h ⟨x, hxs, List.contains_iff_mem.mp hys⟩).elim
            have h2 : ys.any (fun x => xs.contains x) = false := by
              cases hb : ys.any (fun x => xs.contains x) with
              | false => rfl
              | true =>
                  rw [List.any_eq_true] at hb
                  rcases hb with ⟨x, hys, hxs⟩
                  exact (h ⟨x, List.contains_iff_mem.mp hxs, hys⟩).elim
            rw [h1, h2]

theorem shared_col_field_overlaps (xs ys : List Nat) (f : Nat)
    (hx : f ∈ xs) (hy : f ∈ ys) :
    colFieldsOverlap (some xs) (some ys) = true := by
  unfold colFieldsOverlap
  rw [List.any_eq_true]
  exact ⟨f, hx, List.contains_iff_mem.mpr hy⟩

theorem disjoint_col_fields_ok :
    colFieldsOverlap (some [0, 2]) (some [1, 3]) = false := by
  decide

-- ---------------------------------------------------------------------------
-- MoveState lattice and 2-bit bitplane equivalence (mirrors mod.rs:98-146, move_states.rs)

inductive MoveState where
  | uninit
  | init
  | moved
  | maybeMoved
  | partialUnknown
  | partialMoved (paths : List (List StaticProj))
  deriving Repr, BEq

def MoveState.ownsStorage : MoveState → Bool
  | .init | .partialMoved _ | .partialUnknown => true
  | .uninit | .moved | .maybeMoved => false

def MoveState.join : MoveState → MoveState → MoveState
  | .uninit, .uninit => .uninit
  | .init, .init => .init
  | .moved, .moved => .moved
  | .uninit, .init => .maybeMoved
  | .init, .uninit => .maybeMoved
  | .maybeMoved, _ => .maybeMoved
  | _, .maybeMoved => .maybeMoved
  | .moved, .init => .maybeMoved
  | .init, .moved => .maybeMoved
  | .moved, .uninit => .moved
  | .uninit, .moved => .moved
  | .partialUnknown, other => if other.ownsStorage then .partialUnknown else .maybeMoved
  | other, .partialUnknown => if other.ownsStorage then .partialUnknown else .maybeMoved
  | .partialMoved a, .partialMoved b => .partialMoved (a ++ b)
  | .partialMoved a, .init => .partialMoved a
  | .init, .partialMoved a => .partialMoved a
  | .partialMoved _, .moved => .maybeMoved
  | .moved, .partialMoved _ => .maybeMoved
  | .partialMoved _, .uninit => .maybeMoved
  | .uninit, .partialMoved _ => .maybeMoved

/-- 2-bit simple move state encoding used in L02 `MoveWord` (`move_states.rs:46,155-156`). -/
inductive SimpleMove where
  | uninit | init | moved | maybeMoved
  deriving Repr, BEq, DecidableEq

def SimpleMove.toMoveState : SimpleMove → MoveState
  | .uninit => .uninit
  | .init => .init
  | .moved => .moved
  | .maybeMoved => .maybeMoved

def SimpleMove.bits : SimpleMove → Bool × Bool
  | .uninit => (false, false)
  | .init => (true, false)
  | .moved => (false, true)
  | .maybeMoved => (true, true)

def SimpleMove.ofBits : Bool × Bool → SimpleMove
  | (false, false) => .uninit
  | (true, false) => .init
  | (false, true) => .moved
  | (true, true) => .maybeMoved

def bitplaneJoin (l r : Bool × Bool) : Bool × Bool :=
  (l.1 || r.1, l.2 || r.2 || xor l.1 r.1)

/-- L02's 4-instruction SIMD bitplane join agrees with `MoveState.join` on all 16 pairs. -/
theorem bitplaneJoin_matches_moveState_join (a b : SimpleMove) :
    (SimpleMove.ofBits (bitplaneJoin a.bits b.bits)).toMoveState =
      a.toMoveState.join b.toMoveState := by
  cases a <;> cases b <;> rfl

/-- L02's `owns_mask = p0 & !p1` matches `ownsStorage` on all simple states. -/
theorem ownsMask_matches_simple (a : SimpleMove) :
    (a.bits.1 && !a.bits.2) = a.toMoveState.ownsStorage := by
  cases a <;> rfl

theorem partial_moved_join_preserves_mem (a b : List (List StaticProj))
    (p : List StaticProj) (hp : p ∈ a ∨ p ∈ b) :
    match MoveState.join (.partialMoved a) (.partialMoved b) with
    | .partialMoved u => p ∈ u
    | _ => False := by
  simp only [MoveState.join, List.mem_append]
  exact hp

-- ---------------------------------------------------------------------------
-- Partial-move drop decomposition (mirrors L02 drops.rs:103-223, Round 2 defect #7)

/-- Simple flat struct schema: field index `0 .. n-1` where each field may need drop. -/
def pathIsPrefix : List Nat → List Nat → Bool
  | [], _ => true
  | _, [] => false
  | x :: xs, y :: ys => (x == y) && pathIsPrefix xs ys

def isMovedUnder (moved : List (List Nat)) (prefixPath : List Nat) : Bool :=
  moved.any (fun m => pathIsPrefix m prefixPath)

/-- A field tree modeling structs/tuples/scalars for drop decomposition. -/
inductive DropTy where
  | scalar
  | owned
  | pair (left right : DropTy)
  deriving Repr, BEq, DecidableEq

def DropTy.needsDrop : DropTy → Bool
  | .scalar => false
  | .owned => true
  | .pair l r => l.needsDrop || r.needsDrop

def hasMovedChild (moved : List (List Nat)) (prefixPath : List Nat) : Bool :=
  moved.any (fun m => decide (prefixPath.length < m.length) && pathIsPrefix prefixPath m)

/-- All owning leaf paths under `ty` at `prefixPath`. -/
def owningLeaves (prefixPath : List Nat) : DropTy → List (List Nat)
  | .scalar => []
  | .owned => [prefixPath]
  | .pair l r => owningLeaves (prefixPath ++ [0]) l ++ owningLeaves (prefixPath ++ [1]) r

/-- Exact Lean mirror of L02 `collect_live_drop_places` (`drops.rs:103-140`). -/
def collectLiveDropPlaces (moved : List (List Nat)) (prefixPath : List Nat) :
    DropTy → List (List Nat)
  | .scalar => []
  | .owned =>
      if isMovedUnder moved prefixPath then []
      else if !hasMovedChild moved prefixPath then [prefixPath]
      else []
  | .pair l r =>
      if isMovedUnder moved prefixPath then []
      else if !hasMovedChild moved prefixPath then
        if (DropTy.pair l r).needsDrop then [prefixPath] else []
      else
        collectLiveDropPlaces moved (prefixPath ++ [1]) r ++
        collectLiveDropPlaces moved (prefixPath ++ [0]) l

/-- Exact Lean mirror of L02 `collect_moved_diff_drops` (`drops.rs:160-223`). -/
def collectMovedDiffDrops (predMoved : Option (List (List Nat)))
    (succMoved : List (List Nat)) (prefixPath : List Nat) : DropTy → List (List Nat)
  | .scalar => []
  | .owned =>
      let alreadyInPred := match predMoved with
        | some pm => isMovedUnder pm prefixPath
        | none => false
      if alreadyInPred then []
      else if isMovedUnder succMoved prefixPath then
        match predMoved with
        | none => [prefixPath]
        | some pm => collectLiveDropPlaces pm prefixPath .owned
      else []
  | .pair l r =>
      let alreadyInPred := match predMoved with
        | some pm => isMovedUnder pm prefixPath
        | none => false
      if alreadyInPred then []
      else if isMovedUnder succMoved prefixPath then
        match predMoved with
        | none => if (DropTy.pair l r).needsDrop then [prefixPath] else []
        | some pm => collectLiveDropPlaces pm prefixPath (.pair l r)
      else if !hasMovedChild succMoved prefixPath then []
      else
        collectMovedDiffDrops predMoved succMoved (prefixPath ++ [1]) r ++
        collectMovedDiffDrops predMoved succMoved (prefixPath ++ [0]) l

theorem pathIsPrefix_refl : ∀ p : List Nat, pathIsPrefix p p = true
  | [] => rfl
  | _ :: xs => by simp [pathIsPrefix, pathIsPrefix_refl xs]

theorem pathIsPrefix_trans :
    ∀ a b c : List Nat, pathIsPrefix a b = true → pathIsPrefix b c = true → pathIsPrefix a c = true
  | [], _, _, _, _ => rfl
  | _ :: _, [], _, h1, _ => by simp [pathIsPrefix] at h1
  | _ :: _, _ :: _, [], _, h2 => by simp [pathIsPrefix] at h2
  | a :: as, b :: bs, c :: cs, h1, h2 => by
      simp only [pathIsPrefix, Bool.and_eq_true, beq_iff_eq] at h1 h2 ⊢
      exact ⟨h1.1.trans h2.1, pathIsPrefix_trans as bs cs h1.2 h2.2⟩

theorem pathIsPrefix_append_right (a b : List Nat) :
    pathIsPrefix a (a ++ b) = true := by
  induction a with
  | nil => rfl
  | cons x xs ih => simp [pathIsPrefix, ih]

theorem pathIsPrefix_of_not_eq_head (x y : Nat) (xs ys : List Nat) (h : x ≠ y) :
    pathIsPrefix (x :: xs) (y :: ys) = false := by
  simp [pathIsPrefix, h]

theorem isMovedUnder_mono (moved : List (List Nat)) (p q : List Nat)
    (hpq : pathIsPrefix p q = true) (hm : isMovedUnder moved p = true) :
    isMovedUnder moved q = true := by
  unfold isMovedUnder at hm ⊢
  rw [List.any_eq_true] at hm ⊢
  rcases hm with ⟨m, hmem, hpref⟩
  exact ⟨m, hmem, pathIsPrefix_trans m p q hpref hpq⟩

theorem pathIsPrefix_child_disjoint (pref : List Nat) (a b : Nat) (sa sb : List Nat)
    (hab : a ≠ b) :
    pathIsPrefix (pref ++ a :: sa) (pref ++ b :: sb) = false := by
  induction pref with
  | nil => simp [pathIsPrefix, hab]
  | cons x xs ih => simp [pathIsPrefix, ih]

theorem pathIsPrefix_append_elim (pref p q : List Nat)
    (h : pathIsPrefix (pref ++ p) (pref ++ q) = true) :
    pathIsPrefix p q = true := by
  induction pref with
  | nil => simpa using h
  | cons x xs ih =>
      simp only [List.cons_append, pathIsPrefix, Bool.and_eq_true] at h
      exact ih h.2

/-- A moved-path list is well-formed below `(ty, pref)` if no moved path
    descends strictly below an atomic `.owned` or `.scalar` leaf. -/
def validMovedAt (moved : List (List Nat)) (pref : List Nat) : DropTy → Prop
  | .scalar => hasMovedChild moved pref = false
  | .owned => hasMovedChild moved pref = false
  | .pair l r =>
      validMovedAt moved (pref ++ [0]) l ∧
      validMovedAt moved (pref ++ [1]) r ∧
      ∀ m ∈ moved, pathIsPrefix pref m = true →
        pref.length < m.length →
        pathIsPrefix (pref ++ [0]) m = true ∨ pathIsPrefix (pref ++ [1]) m = true

theorem leaf_mem_has_prefix (pref leaf : List Nat) (ty : DropTy)
    (h : leaf ∈ owningLeaves pref ty) :
    pathIsPrefix pref leaf = true := by
  induction ty generalizing pref with
  | scalar => simp [owningLeaves] at h
  | owned =>
      simp [owningLeaves] at h
      subst h
      exact pathIsPrefix_refl _
  | pair l r ihl ihr =>
      simp only [owningLeaves, List.mem_append] at h
      cases h with
      | inl hl =>
          exact pathIsPrefix_trans pref (pref ++ [0]) leaf
            (pathIsPrefix_append_right pref [0]) (ihl (pref ++ [0]) hl)
      | inr hr =>
          exact pathIsPrefix_trans pref (pref ++ [1]) leaf
            (pathIsPrefix_append_right pref [1]) (ihr (pref ++ [1]) hr)

/-- Count how many emitted drop places cover a given leaf path. -/
def coverCount (drops : List (List Nat)) (leaf : List Nat) : Nat :=
  drops.countP (fun d => pathIsPrefix d leaf)

theorem coverCount_append (a b : List (List Nat)) (leaf : List Nat) :
    coverCount (a ++ b) leaf = coverCount a leaf + coverCount b leaf := by
  simp [coverCount, List.countP_append]

theorem coverCount_zero_of_no_prefix (drops : List (List Nat)) (leaf : List Nat)
    (h : ∀ d ∈ drops, pathIsPrefix d leaf = false) :
    coverCount drops leaf = 0 := by
  induction drops with
  | nil => rfl
  | cons d ds ih =>
      have hd := h d (List.Mem.head ds)
      have hds : ∀ x ∈ ds, pathIsPrefix x leaf = false :=
        fun x hx => h x (List.Mem.tail d hx)
      unfold coverCount at ih ⊢
      simp [hd, ih hds]

private theorem prefix_split_disjoint (p d leaf : List Nat) (a b : Nat) (hab : a ≠ b)
    (hd : pathIsPrefix (p ++ [a]) d = true)
    (hl : pathIsPrefix (p ++ [b]) leaf = true) :
    pathIsPrefix d leaf = false := by
  induction p generalizing d leaf with
  | nil =>
      cases d with
      | nil => simp [pathIsPrefix] at hd
      | cons x xs =>
          cases leaf with
          | nil => simp [pathIsPrefix] at hl
          | cons y ys =>
              simp only [List.nil_append, pathIsPrefix, Bool.and_eq_true, beq_iff_eq] at hd hl
              have hxy : x ≠ y := fun h => hab (hd.1.trans (h.trans hl.1.symm))
              simp [pathIsPrefix, hxy]
  | cons z zs ih =>
      cases d with
      | nil => simp [pathIsPrefix] at hd
      | cons x xs =>
          cases leaf with
          | nil => simp [pathIsPrefix] at hl
          | cons y ys =>
              simp only [List.cons_append, pathIsPrefix, Bool.and_eq_true, beq_iff_eq] at hd hl
              have hxy : x = y := hd.1.symm.trans hl.1
              simp [pathIsPrefix, hxy, ih xs ys hd.2 hl.2]

theorem collectLiveDropPlaces_subset_prefix (moved : List (List Nat)) (pref : List Nat)
    (ty : DropTy) :
    ∀ d ∈ collectLiveDropPlaces moved pref ty, pathIsPrefix pref d = true := by
  induction ty generalizing pref with
  | scalar =>
      intro d hd; simp [collectLiveDropPlaces] at hd
  | owned =>
      intro d hd
      simp only [collectLiveDropPlaces] at hd
      split at hd
      · cases hd
      · split at hd
        · simp only [List.mem_singleton] at hd; subst hd; exact pathIsPrefix_refl _
        · cases hd
  | pair l r ihl ihr =>
      intro d hd
      simp only [collectLiveDropPlaces] at hd
      split at hd
      · cases hd
      · split at hd
        · by_cases hnd : (DropTy.pair l r).needsDrop = true
          · simp only [hnd, ↓reduceIte, List.mem_singleton] at hd
            subst hd
            exact pathIsPrefix_refl _
          · simp only [hnd, Bool.false_eq_true, ↓reduceIte] at hd
            cases hd
        · simp only [List.mem_append] at hd
          cases hd with
          | inl hr =>
              exact pathIsPrefix_trans pref (pref ++ [1]) d
                (pathIsPrefix_append_right pref [1]) (ihr (pref ++ [1]) d hr)
          | inr hl =>
              exact pathIsPrefix_trans pref (pref ++ [0]) d
                (pathIsPrefix_append_right pref [0]) (ihl (pref ++ [0]) d hl)

theorem not_moved_of_no_child (moved : List (List Nat)) (pref leaf : List Nat)
    (hpref : pathIsPrefix pref leaf = true)
    (hm : isMovedUnder moved pref = false)
    (hc : hasMovedChild moved pref = false) :
    isMovedUnder moved leaf = false := by
  cases hl : isMovedUnder moved leaf with
  | false => rfl
  | true =>
      exfalso
      unfold isMovedUnder at hl
      rw [List.any_eq_true] at hl
      rcases hl with ⟨m, hmem, hmleaf⟩
      -- Both `m` and `pref` are prefixes of `leaf`, so one is a prefix of the other.
      have cmp : ∀ a b c : List Nat,
          pathIsPrefix a c = true → pathIsPrefix b c = true →
          pathIsPrefix a b = true ∨ (b.length < a.length ∧ pathIsPrefix b a = true) := by
        intro a
        induction a with
        | nil => intro b c _ _; left; rfl
        | cons x xs ih =>
            intro b c hac hbc
            cases b with
            | nil =>
                right
                exact ⟨Nat.zero_lt_succ _, rfl⟩
            | cons y ys =>
                cases c with
                | nil => simp [pathIsPrefix] at hac
                | cons z zs =>
                    simp only [pathIsPrefix, Bool.and_eq_true, beq_iff_eq] at hac hbc
                    rcases ih ys zs hac.2 hbc.2 with h1 | ⟨hlen, h2⟩
                    · left; simp [pathIsPrefix, hac.1.trans hbc.1.symm, h1]
                    · right; exact ⟨Nat.succ_lt_succ hlen, by simp [pathIsPrefix, hbc.1.trans hac.1.symm, h2]⟩
      rcases cmp m pref leaf hmleaf hpref with hmp | ⟨hlen, hpm⟩
      · have htrue : isMovedUnder moved pref = true := by
          unfold isMovedUnder
          rw [List.any_eq_true]
          exact ⟨m, hmem, hmp⟩
        rw [hm] at htrue; cases htrue
      · have htrue : hasMovedChild moved pref = true := by
          unfold hasMovedChild
          rw [List.any_eq_true]
          exact ⟨m, hmem, by simp [hlen, hpm]⟩
        rw [hc] at htrue; cases htrue

/-- Exact single-drop theorem for L02 `collect_live_drop_places` (Round 2 defect #7):
    Every unmoved owning leaf is covered by **exactly one** emitted drop place
    (no leak AND no double-drop); every moved leaf is covered by **zero**. -/
theorem collectLiveDropPlaces_covers_exact (moved : List (List Nat))
    (ty : DropTy) (pref leaf : List Nat)
    (hvalid : validMovedAt moved pref ty)
    (hleaf : leaf ∈ owningLeaves pref ty) :
    coverCount (collectLiveDropPlaces moved pref ty) leaf =
      if isMovedUnder moved leaf then 0 else 1 := by
  induction ty generalizing pref with
  | scalar => simp [owningLeaves] at hleaf
  | owned =>
      simp only [owningLeaves, List.mem_singleton] at hleaf
      subst hleaf
      simp only [collectLiveDropPlaces]
      unfold validMovedAt at hvalid
      cases hm : isMovedUnder moved leaf with
      | true => simp [coverCount]
      | false =>
          simp [hvalid, coverCount, pathIsPrefix_refl]
  | pair l r ihl ihr =>
      obtain ⟨hvl, hvr, _⟩ := hvalid
      have hpref := leaf_mem_has_prefix pref leaf (.pair l r) hleaf
      simp only [collectLiveDropPlaces]
      cases hm : isMovedUnder moved pref with
      | true =>
          have hlm := isMovedUnder_mono moved pref leaf hpref hm
          simp [hlm, coverCount]
      | false =>
          cases hc : hasMovedChild moved pref with
          | true =>
              simp only [Bool.false_eq_true, ↓reduceIte, Bool.not_true]
              rw [coverCount_append]
              simp only [owningLeaves, List.mem_append] at hleaf
              cases hleaf with
              | inl hl =>
                  have hno_r : ∀ d ∈ collectLiveDropPlaces moved (pref ++ [1]) r,
                      pathIsPrefix d leaf = false := fun d hd =>
                    prefix_split_disjoint pref d leaf 1 0 (by decide)
                      (collectLiveDropPlaces_subset_prefix moved (pref ++ [1]) r d hd)
                      (leaf_mem_has_prefix (pref ++ [0]) leaf l hl)
                  rw [coverCount_zero_of_no_prefix _ _ hno_r, Nat.zero_add]
                  exact ihl (pref ++ [0]) hvl hl
              | inr hr =>
                  have hno_l : ∀ d ∈ collectLiveDropPlaces moved (pref ++ [0]) l,
                      pathIsPrefix d leaf = false := fun d hd =>
                    prefix_split_disjoint pref d leaf 0 1 (by decide)
                      (collectLiveDropPlaces_subset_prefix moved (pref ++ [0]) l d hd)
                      (leaf_mem_has_prefix (pref ++ [1]) leaf r hr)
                  rw [coverCount_zero_of_no_prefix _ _ hno_l, Nat.add_zero]
                  exact ihr (pref ++ [1]) hvr hr
          | false =>
              have hnd : (DropTy.pair l r).needsDrop = true := by
                have go : ∀ t p, leaf ∈ owningLeaves p t → t.needsDrop = true := by
                  intro t
                  induction t with
                  | scalar => intro p h; simp [owningLeaves] at h
                  | owned => intro _ _; rfl
                  | pair l' r' ihl' ihr' =>
                      intro p h
                      simp only [owningLeaves, List.mem_append] at h
                      cases h with
                      | inl hl' => simp [DropTy.needsDrop, ihl' _ hl']
                      | inr hr' => simp [DropTy.needsDrop, ihr' _ hr']
                exact go (.pair l r) pref hleaf
              have hlm := not_moved_of_no_child moved pref leaf hpref hm hc
              simp [hnd, hlm, coverCount, hpref]

theorem collectMovedDiffDrops_subset_prefix
    (predMoved : Option (List (List Nat))) (succMoved : List (List Nat))
    (pref : List Nat) (ty : DropTy) :
    ∀ d ∈ collectMovedDiffDrops predMoved succMoved pref ty, pathIsPrefix pref d = true := by
  induction ty generalizing pref with
  | scalar =>
      intro d hd; simp [collectMovedDiffDrops] at hd
  | owned =>
      intro d hd
      cases predMoved with
      | none =>
          simp only [collectMovedDiffDrops, Bool.false_eq_true, ↓reduceIte] at hd
          cases hs : isMovedUnder succMoved pref <;> simp only [hs, ↓reduceIte, Bool.false_eq_true] at hd
          · cases hd
          · simp only [List.mem_singleton] at hd; subst hd; exact pathIsPrefix_refl _
      | some pm =>
          simp only [collectMovedDiffDrops] at hd
          cases hp : isMovedUnder pm pref <;> simp only [hp, ↓reduceIte, Bool.false_eq_true] at hd
          · cases hs : isMovedUnder succMoved pref <;> simp only [hs, ↓reduceIte, Bool.false_eq_true] at hd
            · cases hd
            · exact collectLiveDropPlaces_subset_prefix pm pref .owned d hd
          · cases hd
  | pair l r ihl ihr =>
      intro d hd
      cases predMoved with
      | none =>
          simp only [collectMovedDiffDrops, Bool.false_eq_true, ↓reduceIte] at hd
          cases hs : isMovedUnder succMoved pref <;> simp only [hs, ↓reduceIte, Bool.false_eq_true] at hd
          · cases hc : hasMovedChild succMoved pref <;> simp only [hc, Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true] at hd
            · cases hd
            · simp only [List.mem_append] at hd
              cases hd with
              | inl hr =>
                  exact pathIsPrefix_trans pref (pref ++ [1]) d
                    (pathIsPrefix_append_right pref [1]) (ihr (pref ++ [1]) d hr)
              | inr hl =>
                  exact pathIsPrefix_trans pref (pref ++ [0]) d
                    (pathIsPrefix_append_right pref [0]) (ihl (pref ++ [0]) d hl)
          · by_cases hnd : (DropTy.pair l r).needsDrop = true
            · simp only [hnd, ↓reduceIte, List.mem_singleton] at hd; subst hd; exact pathIsPrefix_refl _
            · simp only [hnd, Bool.false_eq_true, ↓reduceIte] at hd; cases hd
      | some pm =>
          simp only [collectMovedDiffDrops] at hd
          cases hp : isMovedUnder pm pref <;> simp only [hp, ↓reduceIte, Bool.false_eq_true] at hd
          · cases hs : isMovedUnder succMoved pref <;> simp only [hs, ↓reduceIte, Bool.false_eq_true] at hd
            · cases hc : hasMovedChild succMoved pref <;> simp only [hc, Bool.not_true, Bool.not_false, ↓reduceIte, Bool.false_eq_true] at hd
              · cases hd
              · simp only [List.mem_append] at hd
                cases hd with
                | inl hr =>
                    exact pathIsPrefix_trans pref (pref ++ [1]) d
                      (pathIsPrefix_append_right pref [1]) (ihr (pref ++ [1]) d hr)
                | inr hl =>
                    exact pathIsPrefix_trans pref (pref ++ [0]) d
                      (pathIsPrefix_append_right pref [0]) (ihl (pref ++ [0]) d hl)
            · exact collectLiveDropPlaces_subset_prefix pm pref (.pair l r) d hd
          · cases hd

/-- Exact CFG-edge diff-drop theorem for L02 `collect_moved_diff_drops` (Round 2 defect #7):
    On edge `pred -> succ`, a leaf is dropped **exactly once** iff it is still live
    in `pred` and moved in `succ`; otherwise it is dropped **zero** times. -/
theorem collectMovedDiffDrops_exact
    (predMoved : Option (List (List Nat))) (succMoved : List (List Nat))
    (ty : DropTy) (pref leaf : List Nat)
    (hvpred : match predMoved with | none => True | some pm => validMovedAt pm pref ty)
    (hleaf : leaf ∈ owningLeaves pref ty) :
    coverCount (collectMovedDiffDrops predMoved succMoved pref ty) leaf =
      let liveInPred := match predMoved with
        | none => true
        | some pm => !isMovedUnder pm leaf
      if liveInPred && isMovedUnder succMoved leaf then 1 else 0 := by
  induction ty generalizing pref with
  | scalar => simp [owningLeaves] at hleaf
  | owned =>
      simp only [owningLeaves, List.mem_singleton] at hleaf
      subst hleaf
      simp only [collectMovedDiffDrops]
      cases predMoved with
      | none =>
          cases hs : isMovedUnder succMoved leaf with
          | true => simp [coverCount, pathIsPrefix_refl]
          | false => simp [coverCount]
      | some pm =>
          cases hp : isMovedUnder pm leaf with
          | true => simp [hp, coverCount]
          | false =>
              cases hs : isMovedUnder succMoved leaf with
              | true =>
                  have := collectLiveDropPlaces_covers_exact pm .owned leaf leaf hvpred
                    (by simp [owningLeaves])
                  simpa [hp, hs] using this
              | false => simp [hp, coverCount]
  | pair l r ihl ihr =>
      have hpref := leaf_mem_has_prefix pref leaf (.pair l r) hleaf
      have hnd : (DropTy.pair l r).needsDrop = true := by
        have go : ∀ t p, leaf ∈ owningLeaves p t → t.needsDrop = true := by
          intro t
          induction t with
          | scalar => intro _ h; simp [owningLeaves] at h
          | owned => intro _ _; rfl
          | pair l' r' ihl' ihr' =>
              intro p h
              simp only [owningLeaves, List.mem_append] at h
              cases h with
              | inl hl' => simp [DropTy.needsDrop, ihl' _ hl']
              | inr hr' => simp [DropTy.needsDrop, ihr' _ hr']
        exact go (.pair l r) pref hleaf
      cases predMoved with
      | none =>
          simp only [collectMovedDiffDrops, Bool.false_eq_true, ↓reduceIte]
          cases hs : isMovedUnder succMoved pref with
          | true =>
              have hsl := isMovedUnder_mono succMoved pref leaf hpref hs
              simp [hnd, hsl, coverCount, hpref]
          | false =>
              cases hc : hasMovedChild succMoved pref with
              | true =>
                  simp only [Bool.not_true, Bool.false_eq_true, ↓reduceIte]
                  rw [coverCount_append]
                  simp only [owningLeaves, List.mem_append] at hleaf
                  cases hleaf with
                  | inl hl =>
                      have hno_r : ∀ d ∈ collectMovedDiffDrops none succMoved (pref ++ [1]) r,
                          pathIsPrefix d leaf = false := fun d hd =>
                        prefix_split_disjoint pref d leaf 1 0 (by decide)
                          (collectMovedDiffDrops_subset_prefix none succMoved (pref ++ [1]) r d hd)
                          (leaf_mem_has_prefix (pref ++ [0]) leaf l hl)
                      rw [coverCount_zero_of_no_prefix _ _ hno_r, Nat.zero_add]
                      exact ihl (pref ++ [0]) trivial hl
                  | inr hr =>
                      have hno_l : ∀ d ∈ collectMovedDiffDrops none succMoved (pref ++ [0]) l,
                          pathIsPrefix d leaf = false := fun d hd =>
                        prefix_split_disjoint pref d leaf 0 1 (by decide)
                          (collectMovedDiffDrops_subset_prefix none succMoved (pref ++ [0]) l d hd)
                          (leaf_mem_has_prefix (pref ++ [1]) leaf r hr)
                      rw [coverCount_zero_of_no_prefix _ _ hno_l, Nat.add_zero]
                      exact ihr (pref ++ [1]) trivial hr
              | false =>
                  have hsl := not_moved_of_no_child succMoved pref leaf hpref hs hc
                  simp [hsl, coverCount]
      | some pm =>
          simp only [collectMovedDiffDrops]
          cases hp : isMovedUnder pm pref with
          | true =>
              have hpl := isMovedUnder_mono pm pref leaf hpref hp
              simp [hpl, coverCount]
          | false =>
              simp only [Bool.false_eq_true, ↓reduceIte]
              cases hs : isMovedUnder succMoved pref with
              | true =>
                  have hsl := isMovedUnder_mono succMoved pref leaf hpref hs
                  have hcov := collectLiveDropPlaces_covers_exact pm (.pair l r) pref leaf hvpred hleaf
                  simp only [↓reduceIte, hcov, hsl]
                  cases isMovedUnder pm leaf <;> rfl
              | false =>
                  cases hc : hasMovedChild succMoved pref with
                  | true =>
                      simp only [Bool.not_true, Bool.false_eq_true, ↓reduceIte]
                      rw [coverCount_append]
                      simp only [owningLeaves, List.mem_append] at hleaf
                      cases hleaf with
                      | inl hl =>
                          have hno_r : ∀ d ∈ collectMovedDiffDrops (some pm) succMoved (pref ++ [1]) r,
                              pathIsPrefix d leaf = false := fun d hd =>
                            prefix_split_disjoint pref d leaf 1 0 (by decide)
                              (collectMovedDiffDrops_subset_prefix (some pm) succMoved (pref ++ [1]) r d hd)
                              (leaf_mem_has_prefix (pref ++ [0]) leaf l hl)
                          rw [coverCount_zero_of_no_prefix _ _ hno_r, Nat.zero_add]
                          exact ihl (pref ++ [0]) hvpred.1 hl
                      | inr hr =>
                          have hno_l : ∀ d ∈ collectMovedDiffDrops (some pm) succMoved (pref ++ [0]) l,
                              pathIsPrefix d leaf = false := fun d hd =>
                            prefix_split_disjoint pref d leaf 0 1 (by decide)
                              (collectMovedDiffDrops_subset_prefix (some pm) succMoved (pref ++ [0]) l d hd)
                              (leaf_mem_has_prefix (pref ++ [1]) leaf r hr)
                          rw [coverCount_zero_of_no_prefix _ _ hno_l, Nat.add_zero]
                          exact ihr (pref ++ [1]) hvpred.2.1 hr
                  | false =>
                      have hsl := not_moved_of_no_child succMoved pref leaf hpref hs hc
                      simp [hsl, coverCount]

end Slime.Ownership
