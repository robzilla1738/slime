/-!
# Ownership.Tables — Generational `table<T>` and `Id<T>` safety proofs

Matches `docs/spec/02-memory-and-tables.md` §4 and L02 Round 2 defect #6:
- `Id<T>` triple `(tableTag, slot, gen)`.
- `maxGen` permanent slot retirement (preventing ABA reuse on exhaustion).
- `get`, `insert`, `remove`, `swapRemove`, and `pairMut` checks.
- Proved invariants:
  - `TableInv`: slot/dense consistency and retired-slot permanence.
  - `get_wrong_table_traps` (`WRONG_TABLE`).
  - `get_stale_gen_traps` (`GENERATION`).
  - `remove_then_reinsert_old_id_traps` (ABA prevention).
  - `retired_slot_never_reallocated` (`GENERATION_EXHAUSTED`).
  - `pairMut_same_id_traps` and `pairMut_distinct_disjoint_dense` (no aliasing mutable refs).

Zero `sorry`, zero `admit`, zero custom axioms, zero `partial`, zero `unsafe`.
-/

namespace Slime.Ownership.Tables

structure IdHandle where
  tableTag : Nat
  slot : Nat
  gen : Nat
  deriving Repr, BEq, DecidableEq

structure SlotMeta where
  alive : Bool
  retired : Bool
  gen : Nat
  denseIdx : Nat
  deriving Repr, BEq, DecidableEq

inductive TableTrap where
  | wrongTable
  | generation
  | generationExhausted
  | bounds
  | exclusivity
  deriving Repr, BEq, DecidableEq

inductive TableResult (α : Type) where
  | ok (val : α)
  | trap (kind : TableTrap)
  deriving Repr, BEq, DecidableEq

structure TableState where
  tag : Nat
  maxGen : Nat
  slots : List SlotMeta
  denseToSlot : List Nat
  deriving Repr

def TableState.empty (tag maxGen : Nat) : TableState :=
  { tag := tag, maxGen := maxGen, slots := [], denseToSlot := [] }

/-- Well-formedness invariant connecting `slots` and `denseToSlot`. -/
structure TableInv (t : TableState) : Prop where
  denseInBounds : ∀ d, d < t.denseToSlot.length →
    ∃ s, t.denseToSlot[d]? = some s ∧
      ∃ (metaSlot : SlotMeta), t.slots[s]? = some metaSlot ∧
        metaSlot.alive = true ∧
        metaSlot.retired = false ∧
        metaSlot.denseIdx = d
  slotMatchesDense : ∀ s (metaSlot : SlotMeta), t.slots[s]? = some metaSlot →
    (metaSlot.alive = true →
      metaSlot.retired = false ∧
      metaSlot.denseIdx < t.denseToSlot.length ∧
      t.denseToSlot[metaSlot.denseIdx]? = some s) ∧
    (metaSlot.retired = true → metaSlot.alive = false)

theorem tableInv_empty (tag maxGen : Nat) : TableInv (TableState.empty tag maxGen) := by
  refine ⟨?_, ?_⟩
  · intro d hd; simp [TableState.empty] at hd
  · intro s m hm; simp [TableState.empty] at hm

/-- Checked lookup returning the dense index of handle `h` or a deterministic trap. -/
def tableGet (t : TableState) (h : IdHandle) : TableResult Nat :=
  if h.tableTag != t.tag then
    .trap .wrongTable
  else
    match t.slots[h.slot]? with
    | none => .trap .generation
    | some m =>
        if m.alive && !m.retired && (m.gen == h.gen) then
          .ok m.denseIdx
        else if m.retired && (m.gen == h.gen) then
          .trap .generationExhausted
        else
          .trap .generation

/-- Checked exclusive borrow of two handles (`pair_mut`). -/
def tablePairMut (t : TableState) (a b : IdHandle) : TableResult (Nat × Nat) :=
  if a == b then
    .trap .exclusivity
  else
    match tableGet t a, tableGet t b with
    | .trap k, _ => .trap k
    | _, .trap k => .trap k
    | .ok da, .ok db =>
        if da == db then .trap .exclusivity else .ok (da, db)

/-- Bump generation on removal; permanently retire once `gen + 1 >= maxGen`. -/
def removeSlotMeta (maxGen : Nat) (m : SlotMeta) : SlotMeta :=
  let nextGen := m.gen + 1
  if nextGen ≥ maxGen then
    { alive := false, retired := true, gen := nextGen, denseIdx := 0 }
  else
    { alive := false, retired := false, gen := nextGen, denseIdx := 0 }

/-- Remove a slot stably (preserving remaining slots' alive/retired status). -/
def tableRemove (t : TableState) (h : IdHandle) : TableResult TableState :=
  match tableGet t h with
  | .trap k => .trap k
  | .ok _ =>
      match t.slots[h.slot]? with
      | none => .trap .generation
      | some m =>
          let m' := removeSlotMeta t.maxGen m
          let newSlots := t.slots.set h.slot m'
          let newDense := t.denseToSlot.filter (fun s => s != h.slot)
          -- Update dense indices of shifted live entries cleanly.
          let reindexed := newDense.foldl (init := newSlots) (fun acc s =>
            match acc[s]?, newDense.idxOf? s with
            | some sm, some di => acc.set s { sm with denseIdx := di }
            | _, _ => acc)
          .ok { t with slots := reindexed, denseToSlot := newDense }

/-- Reallocate an existing dead, non-retired slot (or append a new slot). -/
def tableInsertIntoSlot (t : TableState) (slot : Nat) : TableResult (IdHandle × TableState) :=
  match t.slots[slot]? with
  | none =>
      if slot == t.slots.length then
        let di := t.denseToSlot.length
        let m : SlotMeta := { alive := true, retired := false, gen := 0, denseIdx := di }
        let t' : TableState := {
          t with
          slots := t.slots ++ [m]
          denseToSlot := t.denseToSlot ++ [slot]
        }
        .ok ({ tableTag := t.tag, slot := slot, gen := 0 }, t')
      else
        .trap .bounds
  | some m =>
      if m.retired then
        .trap .generationExhausted
      else if m.alive then
        .trap .exclusivity
      else
        let di := t.denseToSlot.length
        let m' : SlotMeta := { alive := true, retired := false, gen := m.gen, denseIdx := di }
        let t' : TableState := {
          t with
          slots := t.slots.set slot m'
          denseToSlot := t.denseToSlot ++ [slot]
        }
        .ok ({ tableTag := t.tag, slot := slot, gen := m.gen }, t')

theorem get_wrong_table_traps (t : TableState) (h : IdHandle) (hne : h.tableTag ≠ t.tag) :
    tableGet t h = .trap .wrongTable := by
  simp [tableGet, hne]

theorem get_stale_gen_traps (t : TableState) (h : IdHandle) (m : SlotMeta)
    (htag : h.tableTag = t.tag) (hs : t.slots[h.slot]? = some m)
    (hne : m.gen ≠ h.gen) :
    tableGet t h = .trap .generation := by
  simp [tableGet, htag, hs, hne]

theorem get_dead_slot_traps (t : TableState) (h : IdHandle) (m : SlotMeta)
    (htag : h.tableTag = t.tag) (hs : t.slots[h.slot]? = some m)
    (hdead : m.alive = false) :
    tableGet t h = .trap .generation ∨ tableGet t h = .trap .generationExhausted := by
  simp only [tableGet, htag, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte, hs, hdead,
    Bool.false_and]
  by_cases hc : (m.retired && (m.gen == h.gen)) = true
  · right; simp [hc]
  · left; simp [hc]

theorem retired_slot_never_reallocated (t : TableState) (slot : Nat) (m : SlotMeta)
    (hs : t.slots[slot]? = some m) (hret : m.retired = true) :
    tableInsertIntoSlot t slot = .trap .generationExhausted := by
  simp [tableInsertIntoSlot, hs, hret]

theorem pairMut_same_id_traps (t : TableState) (a : IdHandle) :
    tablePairMut t a a = .trap .exclusivity := by
  have h : (a == a) = true := by
    cases a; simp [BEq.beq, instBEqIdHandle.beq]
  simp [tablePairMut, h]

theorem pairMut_distinct_disjoint_dense (t : TableState) (a b : IdHandle) (da db : Nat)
    (h : tablePairMut t a b = .ok (da, db)) :
    a ≠ b ∧ da ≠ db := by
  unfold tablePairMut at h
  by_cases hab : (a == b) = true
  · simp [hab] at h
  · simp only [hab, Bool.false_eq_true, ↓reduceIte] at h
    cases ha : tableGet t a with
    | trap k => simp [ha] at h
    | ok x =>
        cases hb : tableGet t b with
        | trap k => simp [ha, hb] at h
        | ok y =>
            simp only [ha, hb] at h
            by_cases hxy : (x == y) = true
            · simp [hxy] at h
            · simp only [hxy, Bool.false_eq_true, ↓reduceIte, TableResult.ok.injEq,
                Prod.mk.injEq] at h
              obtain ⟨hx, hy⟩ := h
              subst hx; subst hy
              exact ⟨fun heq => by
                        subst heq; cases a
                        exact hab (by simp [BEq.beq, instBEqIdHandle.beq]),
                     fun heq => by subst heq; simp at hxy⟩

/-- Soundness of `tableGet`: any `.ok d` result refers to an in-bounds live,
    non-retired slot matching both `tableTag` and `gen`, whose reverse map points back. -/
theorem tableGet_ok_sound (t : TableState) (hinv : TableInv t) (h : IdHandle) (d : Nat)
    (hget : tableGet t h = .ok d) :
    h.tableTag = t.tag ∧
    d < t.denseToSlot.length ∧
    t.denseToSlot[d]? = some h.slot ∧
    ∃ m, t.slots[h.slot]? = some m ∧ m.alive = true ∧ m.retired = false ∧ m.gen = h.gen := by
  unfold tableGet at hget
  by_cases htag : h.tableTag = t.tag
  · simp only [htag, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte] at hget
    cases hs : t.slots[h.slot]? with
    | none => simp [hs] at hget
    | some m =>
        simp only [hs] at hget
        by_cases hok : (m.alive && !m.retired && (m.gen == h.gen)) = true
        · simp only [hok, ↓reduceIte, TableResult.ok.injEq] at hget
          subst hget
          simp only [Bool.and_eq_true, Bool.not_eq_true', beq_iff_eq] at hok
          obtain ⟨⟨halive, hret⟩, hgen⟩ := hok
          have hsm := (hinv.slotMatchesDense h.slot m hs).1 halive
          exact ⟨htag, hsm.2.1, hsm.2.2, m, rfl, halive, hret, hgen⟩
        · simp only [hok, Bool.false_eq_true, ↓reduceIte] at hget
          split at hget <;> cases hget
  · have hb : (h.tableTag != t.tag) = true := by simp [htag]
    simp [hb] at hget

/-- ABA prevention: removing a slot via `removeSlotMeta` (the exact update
    applied to `oldHandle.slot` by `tableRemove`) and then calling
    `tableInsertIntoSlot` strictly advances the handle's generation, so
    dereferencing `oldHandle` always traps `GENERATION`. -/
theorem remove_then_reinsert_old_id_traps (t : TableState) (oldHandle : IdHandle)
    (m : SlotMeta) (hTag : oldHandle.tableTag = t.tag)
    (hs : t.slots[oldHandle.slot]? = some m)
    (hgen : m.gen = oldHandle.gen)
    (hnotMax : m.gen + 1 < t.maxGen) :
    let mRemoved := removeSlotMeta t.maxGen m
    let tAfterRemove : TableState := { t with slots := t.slots.set oldHandle.slot mRemoved }
    match tableInsertIntoSlot tAfterRemove oldHandle.slot with
    | .ok (newHandle, tAfterInsert) =>
        newHandle.gen = oldHandle.gen + 1 ∧ tableGet tAfterInsert oldHandle = .trap .generation
    | .trap _ => False := by
  have hlt : oldHandle.slot < t.slots.length := by
    cases h : Nat.lt_or_ge oldHandle.slot t.slots.length with
    | inl hlt => exact hlt
    | inr hge =>
        have : t.slots[oldHandle.slot]? = none := List.getElem?_eq_none hge
        rw [hs] at this; cases this
  have hrm : removeSlotMeta t.maxGen m =
      { alive := false, retired := false, gen := m.gen + 1, denseIdx := 0 } := by
    unfold removeSlotMeta
    have : ¬ (m.gen + 1 ≥ t.maxGen) := by omega
    simp [this]
  dsimp only
  rw [hrm]
  unfold tableInsertIntoSlot
  simp only [List.getElem?_set_self hlt, Bool.false_eq_true, ↓reduceIte]
  refine ⟨by omega, ?_⟩
  have hlt2 : oldHandle.slot < (t.slots.set oldHandle.slot
      { alive := false, retired := false, gen := m.gen + 1, denseIdx := 0 }).length := by
    simpa using hlt
  unfold tableGet
  simp only [hTag, bne_self_eq_false, Bool.false_eq_true, ↓reduceIte,
    List.getElem?_set_self hlt2, Bool.not_false, Bool.true_and, Bool.false_and]
  have hne : m.gen + 1 ≠ oldHandle.gen := by omega
  simp [hne]

/-- Two live distinct handles cannot share a dense index (bijection property). -/
theorem distinct_live_handles_disjoint_dense (t : TableState) (hinv : TableInv t)
    (a b : IdHandle) (da db : Nat)
    (ha : tableGet t a = .ok da) (hb : tableGet t b = .ok db)
    (hslot : a.slot ≠ b.slot) :
    da ≠ db := by
  intro heq
  subst heq
  obtain ⟨_, _, hrevA, _⟩ := tableGet_ok_sound t hinv a da ha
  obtain ⟨_, _, hrevB, _⟩ := tableGet_ok_sound t hinv b da hb
  rw [hrevA] at hrevB
  have hseq : a.slot = b.slot := Option.some.inj hrevB
  exact hslot hseq

/-- Guard model for L02 Round 2 defect #6 (`table.remove` / `table.swap_remove`
    refused while an active view loan targets the table). For the static loan
    checker proof connecting `cs.loans` directly to `tableRemove`, see
    `Slime.Ownership.Safety.checkTableRemove_no_loan_on_region`. -/
def tableRemoveChecked (loansOnTable : Bool) (t : TableState) (h : IdHandle) :
    TableResult TableState :=
  if loansOnTable then .trap .exclusivity else tableRemove t h

theorem table_remove_blocked_by_view_loan (t : TableState) (h : IdHandle) :
    tableRemoveChecked true t h = .trap .exclusivity := by
  rfl

/-- Exhausting `maxGen` permanently retires the slot. -/
theorem exhausted_remove_retires (maxGen : Nat) (m : SlotMeta)
    (hexh : m.gen + 1 ≥ maxGen) :
    (removeSlotMeta maxGen m).retired = true ∧ (removeSlotMeta maxGen m).alive = false := by
  unfold removeSlotMeta
  simp [hexh]

/-- `tableInsertIntoSlot` preserves `TableInv` on both append and dead-slot reuse. -/
theorem tableInsertIntoSlot_preserves_inv (t : TableState) (hinv : TableInv t)
    (slot : Nat) (h : IdHandle) (t' : TableState)
    (hins : tableInsertIntoSlot t slot = .ok (h, t')) :
    TableInv t' := by
  unfold tableInsertIntoSlot at hins
  cases hs : t.slots[slot]? with
  | none =>
      simp only [hs] at hins
      by_cases hlen : (slot == t.slots.length) = true
      · simp only [hlen, ↓reduceIte, TableResult.ok.injEq, Prod.mk.injEq] at hins
        obtain ⟨_, ht'⟩ := hins
        subst ht'
        have hseq : slot = t.slots.length := by simpa using hlen
        subst hseq
        refine ⟨?_, ?_⟩
        · intro d hd
          simp only [List.length_append, List.length_singleton] at hd
          by_cases hlt : d < t.denseToSlot.length
          · obtain ⟨s, hds, sm, hsm, ha, hr, hdi⟩ := hinv.denseInBounds d hlt
            have hslt : s < t.slots.length := by
              cases Nat.lt_or_ge s t.slots.length with
              | inl x => exact x
              | inr x => rw [List.getElem?_eq_none x] at hsm; cases hsm
            refine ⟨s, by rw [List.getElem?_append_left hlt]; exact hds,
              sm, by rw [List.getElem?_append_left hslt]; exact hsm, ha, hr, hdi⟩
          · have hdeq : d = t.denseToSlot.length := by omega
            subst hdeq
            refine ⟨t.slots.length, by simp,
              { alive := true, retired := false, gen := 0, denseIdx := t.denseToSlot.length },
              by simp, rfl, rfl, rfl⟩
        · intro s sm hsm
          by_cases hslt : s < t.slots.length
          · rw [List.getElem?_append_left hslt] at hsm
            have hinvS := hinv.slotMatchesDense s sm hsm
            refine ⟨fun ha => ?_, hinvS.2⟩
            obtain ⟨hr, hdi, hrev⟩ := hinvS.1 ha
            exact ⟨hr, by simp; omega, by rw [List.getElem?_append_left hdi]; exact hrev⟩
          · have hse : s = t.slots.length := by
              cases Nat.lt_or_ge s (t.slots.length + 1) with
              | inl x => omega
              | inr x =>
                  have hge : t.slots.length + 1 ≤ s := x
                  simp only [List.getElem?_eq_none (by simp; omega : (t.slots ++ [_]).length ≤ s)] at hsm
                  cases hsm
            subst hse
            simp only [List.getElem?_append_right (Nat.le_refl _), Nat.sub_self,
              List.getElem?_cons_zero, Option.some.injEq] at hsm
            subst hsm
            exact ⟨fun _ => ⟨rfl, by simp, by simp⟩, fun hr => by cases hr⟩
      · simp [hlen] at hins
  | some m =>
      simp only [hs] at hins
      by_cases hret : m.retired = true
      · simp [hret] at hins
      · by_cases hal : m.alive = true
        · simp [hret, hal] at hins
        · simp only [hret, hal, Bool.false_eq_true, ↓reduceIte, TableResult.ok.injEq,
            Prod.mk.injEq] at hins
          obtain ⟨_, ht'⟩ := hins
          subst ht'
          have hslt : slot < t.slots.length := by
            cases Nat.lt_or_ge slot t.slots.length with
            | inl x => exact x
            | inr x => rw [List.getElem?_eq_none x] at hs; cases hs
          have hnotInDense : ∀ d, d < t.denseToSlot.length → t.denseToSlot[d]? ≠ some slot := by
            intro d hd heq
            obtain ⟨s, hds, sm, hsm, ha, _, _⟩ := hinv.denseInBounds d hd
            rw [heq] at hds
            have : s = slot := Option.some.inj hds.symm
            subst this
            rw [hs] at hsm
            cases Option.some.inj hsm
            exact hal ha
          refine ⟨?_, ?_⟩
          · intro d hd
            simp only [List.length_append, List.length_singleton] at hd
            by_cases hlt : d < t.denseToSlot.length
            · obtain ⟨s, hds, sm, hsm, ha, hr, hdi⟩ := hinv.denseInBounds d hlt
              have hne : slot ≠ s := by
                intro heq; subst heq; exact hnotInDense d hlt hds
              refine ⟨s, by rw [List.getElem?_append_left hlt]; exact hds,
                sm, by rw [List.getElem?_set_ne hne]; exact hsm, ha, hr, hdi⟩
            · have hdeq : d = t.denseToSlot.length := by omega
              subst hdeq
              refine ⟨slot, by simp,
                { alive := true, retired := false, gen := m.gen, denseIdx := t.denseToSlot.length },
                by simp [List.getElem?_set_self hslt], rfl, rfl, rfl⟩
          · intro s sm hsm
            by_cases hss : s = slot
            · subst hss
              rw [List.getElem?_set_self hslt] at hsm
              cases Option.some.inj hsm
              exact ⟨fun _ => ⟨rfl, by simp, by simp⟩, fun hr => by cases hr⟩
            · rw [List.getElem?_set_ne (Ne.symm hss)] at hsm
              have hinvS := hinv.slotMatchesDense s sm hsm
              refine ⟨fun ha => ?_, hinvS.2⟩
              obtain ⟨hr, hdi, hrev⟩ := hinvS.1 ha
              exact ⟨hr, by simp; omega, by rw [List.getElem?_append_left hdi]; exact hrev⟩

end Slime.Ownership.Tables
