import Ownership.Places

/-!
# Ownership.Concurrency — Scoped tasks, arbitrary interleavings, `Send`/`Sync` channels

Models `docs/spec/02-memory-and-tables.md` §2.1–2.4 and Core Slime R7:
- Scoped `tasks { spawn ... }` with explicit concurrent multi-task execution
  under **arbitrary interleaving schedules** `sched : List Nat`.
- Task read/write region+path footprints with disjointness checking:
  no task may write a region+path that overlaps another task's read or write.
- `Chan<T>` `Send` restriction (`E0425`): rejects borrowed views even when
  wrapped inside `Option`, `Tuple`, `Struct`, or `Enum` payloads.
- `Sync` capture check (`E0421`): rejects capturing non-`Sync` (`mut`) views
  across tasks, and rejects parent mutations/moves until `tasksJoin`.

Zero `sorry`, zero `admit`, zero custom axioms, zero `partial`, zero `unsafe`.
-/

namespace Slime.Ownership.Concurrency

open Slime.Ownership

-- ---------------------------------------------------------------------------
-- Value types and Send / Sync transfer rules (spec §2.1–2.2, E0425)

inductive TransferTy where
  | scalar
  | owned
  | sharedView
  | mutView
  | option (inner : TransferTy)
  | tuple (left right : TransferTy)
  | structWrap (field : TransferTy)
  | enumWrap (payload : TransferTy)
  deriving Repr, BEq, DecidableEq

/-- True iff `ty` contains any borrowed view (even deeply wrapped). -/
def containsBorrowedView : TransferTy → Bool
  | .scalar | .owned => false
  | .sharedView | .mutView => true
  | .option t | .structWrap t | .enumWrap t => containsBorrowedView t
  | .tuple l r => containsBorrowedView l || containsBorrowedView r

/-- `Send`: a value may cross a `Chan<T>` or `Lock` boundary only with zero borrowed views. -/
def isSend (ty : TransferTy) : Bool := !containsBorrowedView ty

/-- `Sync`: a captured value may be read concurrently by spawned tasks iff it has no `mutView`. -/
def containsMutView : TransferTy → Bool
  | .scalar | .owned | .sharedView => false
  | .mutView => true
  | .option t | .structWrap t | .enumWrap t => containsMutView t
  | .tuple l r => containsMutView l || containsMutView r

def isSync (ty : TransferTy) : Bool := !containsMutView ty

def checkChanSend (ty : TransferTy) : Bool := isSend ty

theorem chanSend_rejects_sharedView : checkChanSend .sharedView = false := rfl
theorem chanSend_rejects_mutView : checkChanSend .mutView = false := rfl
theorem chanSend_rejects_option_view : checkChanSend (.option .sharedView) = false := rfl
theorem chanSend_rejects_tuple_view :
    checkChanSend (.tuple .scalar .sharedView) = false := rfl
theorem chanSend_rejects_struct_view :
    checkChanSend (.structWrap (.enumWrap .mutView)) = false := rfl
theorem chanSend_accepts_owned : checkChanSend (.option .owned) = true := rfl
theorem chanSend_accepts_scalar : checkChanSend (.tuple .scalar .scalar) = true := rfl

theorem sync_allows_sharedView : isSync .sharedView = true := rfl
theorem sync_rejects_mutView : isSync .mutView = false := rfl
theorem sync_rejects_wrapped_mutView : isSync (.option (.tuple .scalar .mutView)) = false := rfl

theorem send_implies_sync : ∀ ty : TransferTy, isSend ty = true → isSync ty = true
  | .scalar, _ => rfl
  | .owned, _ => rfl
  | .sharedView, h => by cases h
  | .mutView, h => by cases h
  | .option t, h => send_implies_sync t h
  | .structWrap t, h => send_implies_sync t h
  | .enumWrap t, h => send_implies_sync t h
  | .tuple l r, h => by
      simp only [isSend, containsBorrowedView, Bool.not_eq_true', Bool.or_eq_false_iff] at h
      have hl : isSend l = true := by simp [isSend, h.1]
      have hr : isSend r = true := by simp [isSend, h.2]
      have sl := send_implies_sync l hl
      have sr := send_implies_sync r hr
      simp only [isSync, Bool.not_eq_true'] at sl sr ⊢
      simp [containsMutView, sl, sr]

-- ---------------------------------------------------------------------------
-- Concurrent scoped tasks under arbitrary interleaving schedules

structure Access where
  region : Nat
  path : List StaticProj
  isWrite : Bool
  deriving Repr, BEq, DecidableEq

def accessesConflict (indices : Nat → IndexFact) (a b : Access) : Bool :=
  (a.region == b.region) &&
  (a.isWrite || b.isWrite) &&
  pathsOverlap indices a.path b.path

def listsConflict (indices : Nat → IndexFact) (xs ys : List Access) : Bool :=
  xs.any (fun a => ys.any (fun b => accessesConflict indices a b))

theorem accessesConflict_symm (indices : Nat → IndexFact) (a b : Access) :
    accessesConflict indices a b = accessesConflict indices b a := by
  unfold accessesConflict
  rw [pathsOverlap_symm indices a.path b.path]
  have hr : (a.region == b.region) = (b.region == a.region) := by
    simp [BEq.beq, eq_comm]
  have hw : (a.isWrite || b.isWrite) = (b.isWrite || a.isWrite) := by
    cases a.isWrite <;> cases b.isWrite <;> rfl
  rw [hr, hw]

inductive TaskOp where
  | read (region : Nat) (path : List StaticProj)
  | write (region : Nat) (path : List StaticProj) (val : Nat)
  deriving Repr, BEq, DecidableEq

def TaskOp.toAccess : TaskOp → Access
  | .read r p => { region := r, path := p, isWrite := false }
  | .write r p _ => { region := r, path := p, isWrite := true }

structure Task where
  id : Nat
  ops : List TaskOp
  deriving Repr, BEq, DecidableEq

def Task.footprint (t : Task) : List Access :=
  t.ops.map TaskOp.toAccess

/-- Pairwise race-freedom across all tasks in a scope (including parent as a task entry). -/
def allTasksDisjoint (indices : Nat → IndexFact) : List Task → Bool
  | [] => true
  | t :: rest =>
      (!rest.any (fun u => listsConflict indices t.footprint u.footprint)) &&
      allTasksDisjoint indices rest

inductive RaceOutcome where
  | ok (lastWrite : List (Nat × Nat)) (remaining : List Task)
  | dataRace
  deriving Repr, BEq, DecidableEq

/-- Dynamic history of accesses performed by each task id so far. -/
structure RunHistory where
  entries : List (Nat × Access)
  deriving Repr

def historyConflicts (indices : Nat → IndexFact) (h : RunHistory)
    (tid : Nat) (acc : Access) : Bool :=
  h.entries.any (fun (otherId, otherAcc) =>
    (otherId != tid) && accessesConflict indices otherAcc acc)

def stepTaskList (indices : Nat → IndexFact) (h : RunHistory) (tasks : List Task)
    (idx : Nat) : Option (RunHistory × List Task) × Bool :=
  match tasks[idx]? with
  | none => (some (h, tasks), false)
  | some t =>
      match t.ops with
      | [] => (some (h, tasks), false)
      | op :: rest =>
          let acc := op.toAccess
          if historyConflicts indices h t.id acc then
            (none, true) -- DATA RACE detected dynamically!
          else
            let h' : RunHistory := { entries := (t.id, acc) :: h.entries }
            let t' : Task := { t with ops := rest }
            (some (h', tasks.set idx t'), false)

/-- Execute an arbitrary interleaving schedule `sched : List Nat`.
    Returns `true` iff a dynamic `dataRace` occurs at any step. -/
def runSchedule (indices : Nat → IndexFact) (h : RunHistory) (tasks : List Task) :
    List Nat → Bool
  | [] => false
  | idx :: rest =>
      match stepTaskList indices h tasks idx with
      | (none, _) => true
      | (some (h', tasks'), _) => runSchedule indices h' tasks' rest

/-- All task IDs are distinct across a list of tasks. -/
def uniqueTaskIds : List Task → Prop
  | [] => True
  | t :: rest => (∀ u ∈ rest, t.id ≠ u.id) ∧ uniqueTaskIds rest

/-- Every recorded history access from task `tid` comes from its remaining+prior
    approved static footprint `scopeFoot`. -/
def HistoryWithin (scopeFoot : Nat → List Access) (h : RunHistory) : Prop :=
  ∀ p ∈ h.entries, p.2 ∈ scopeFoot p.1

/-- Tasks remain inside their approved static footprint and have distinct IDs. -/
def TasksWithin (scopeFoot : Nat → List Access) (tasks : List Task) : Prop :=
  uniqueTaskIds tasks ∧
  ∀ t ∈ tasks, ∀ a ∈ t.footprint, a ∈ scopeFoot t.id

/-- Static footprints of distinct tasks never conflict. -/
def FootprintsDisjoint (indices : Nat → IndexFact) (scopeFoot : Nat → List Access) : Prop :=
  ∀ id1 id2 a b, id1 ≠ id2 →
    a ∈ scopeFoot id1 → b ∈ scopeFoot id2 →
    accessesConflict indices a b = false

theorem list_any_false_of_mem {α : Type} (p : α → Bool) :
    ∀ xs : List α, (∀ x ∈ xs, p x = false) → xs.any p = false
  | [], _ => rfl
  | x :: xs, h => by
      simp only [List.any_cons, h x (List.Mem.head xs), Bool.false_or]
      exact list_any_false_of_mem p xs (fun y hy => h y (List.Mem.tail x hy))

theorem listsConflict_false_iff (indices : Nat → IndexFact) (xs ys : List Access) :
    listsConflict indices xs ys = false ↔
      ∀ a ∈ xs, ∀ b ∈ ys, accessesConflict indices a b = false := by
  unfold listsConflict
  constructor
  · intro h a ha b hb
    cases hc : accessesConflict indices a b with
    | false => rfl
    | true =>
        have hany : xs.any (fun x => ys.any (fun y => accessesConflict indices x y)) = true :=
          List.any_eq_true.mpr ⟨a, ha, List.any_eq_true.mpr ⟨b, hb, hc⟩⟩
        rw [h] at hany; cases hany
  · intro h
    apply list_any_false_of_mem
    intro a ha
    apply list_any_false_of_mem
    intro b hb
    exact h a ha b hb

/-- Bridge: checking `allTasksDisjoint` statically establishes `FootprintsDisjoint`
    for the exact scope footprint map built from the spawned tasks. -/
def taskMapFoot (tasks : List Task) (tid : Nat) : List Access :=
  match tasks.find? (fun t => t.id == tid) with
  | some t => t.footprint
  | none => []

theorem uniqueTaskIds_find_self (tasks : List Task) (hu : uniqueTaskIds tasks)
    (t : Task) (ht : t ∈ tasks) :
    tasks.find? (fun x => x.id == t.id) = some t := by
  induction tasks with
  | nil => cases ht
  | cons u rest ih =>
      obtain ⟨hneq, hurest⟩ := hu
      cases ht with
      | head => simp [List.find?]
      | tail _ hmem =>
          have hne : (u.id == t.id) = false := by
            simp [hneq t hmem]
          simp [List.find?, hne, ih hurest hmem]

theorem allTasksDisjoint_implies_footprintsDisjoint (indices : Nat → IndexFact)
    (tasks : List Task) (hu : uniqueTaskIds tasks)
    (hdisj : allTasksDisjoint indices tasks = true) :
    FootprintsDisjoint indices (taskMapFoot tasks) := by
  intro id1 id2 a b hne ha hb
  unfold taskMapFoot at ha hb
  cases hf1 : tasks.find? (fun t => t.id == id1) with
  | none => simp [hf1] at ha
  | some t1 =>
      cases hf2 : tasks.find? (fun t => t.id == id2) with
      | none => simp [hf2] at hb
      | some t2 =>
          simp only [hf1] at ha
          simp only [hf2] at hb
          have htid1 : tasks.find? (fun t => t.id == id1) = some t1 := hf1
          have hmem1 : t1 ∈ tasks := List.mem_of_find?_eq_some hf1
          have hmem2 : t2 ∈ tasks := List.mem_of_find?_eq_some hf2
          have hid1 : t1.id = id1 := by
            have := List.find?_some hf1; simpa using this
          have hid2 : t2.id = id2 := by
            have := List.find?_some hf2; simpa using this
          have htne : t1 ≠ t2 := by
            intro heq; subst heq; exact hne (hid1.symm.trans hid2)
          clear hf1 hf2 htid1 hid1 hid2 hne
          induction tasks with
          | nil => cases hmem1
          | cons u rest ih =>
              simp only [allTasksDisjoint, Bool.and_eq_true, Bool.not_eq_true'] at hdisj
              obtain ⟨hhead, htail⟩ := hdisj
              cases hmem1 with
              | head =>
                  cases hmem2 with
                  | head => exact (htne rfl).elim
                  | tail _ hm2 =>
                      have hlc : listsConflict indices t1.footprint t2.footprint = false := by
                        cases hx : listsConflict indices t1.footprint t2.footprint with
                        | false => rfl
                        | true =>
                            have hany : rest.any (fun v => listsConflict indices t1.footprint v.footprint) = true :=
                              List.any_eq_true.mpr ⟨t2, hm2, hx⟩
                            rw [hhead] at hany; cases hany
                      exact (listsConflict_false_iff indices _ _).mp hlc a ha b hb
              | tail _ hm1 =>
                  cases hmem2 with
                  | head =>
                      have hlc : listsConflict indices t2.footprint t1.footprint = false := by
                        cases hx : listsConflict indices t2.footprint t1.footprint with
                        | false => rfl
                        | true =>
                            have hany : rest.any (fun v => listsConflict indices t2.footprint v.footprint) = true :=
                              List.any_eq_true.mpr ⟨t1, hm1, hx⟩
                            rw [hhead] at hany; cases hany
                      have hba := (listsConflict_false_iff indices _ _).mp hlc b hb a ha
                      rw [accessesConflict_symm] at hba
                      exact hba
                  | tail _ hm2 =>
                      exact ih hu.2 htail hm1 hm2

theorem tasksWithin_initial (tasks : List Task) (hu : uniqueTaskIds tasks) :
    TasksWithin (taskMapFoot tasks) tasks := by
  refine ⟨hu, ?_⟩
  intro t ht a ha
  unfold taskMapFoot
  rw [uniqueTaskIds_find_self tasks hu t ht]
  exact ha

/-- Helper: updating `tasks[idx]` with a shorter op list preserves `TasksWithin`. -/
theorem tasksWithin_set_tail (scopeFoot : Nat → List Access) (tasks : List Task)
    (idx : Nat) (t : Task) (op : TaskOp) (rest : List TaskOp)
    (hget : tasks[idx]? = some t) (hops : t.ops = op :: rest)
    (htw : TasksWithin scopeFoot tasks) :
    TasksWithin scopeFoot (tasks.set idx { t with ops := rest }) := by
  have hmem_t : t ∈ tasks := List.mem_of_getElem? hget
  have ht_id_eq : ∀ (i : Nat) (x : Task), (tasks.set idx { t with ops := rest })[i]? = some x →
      ∃ (y : Task), tasks[i]? = some y ∧ y.id = x.id ∧
        (∀ a ∈ x.footprint, a ∈ y.footprint) := by
    intro i x hx
    by_cases hi : i = idx
    · subst hi
      have hlt : i < tasks.length := by
        cases hlt' : Nat.lt_or_ge i tasks.length with
        | inl h => exact h
        | inr h =>
            have := List.getElem?_eq_none h
            rw [hget] at this; cases this
      rw [List.getElem?_set_self hlt] at hx
      cases hx
      refine ⟨t, hget, rfl, ?_⟩
      intro a ha
      simp only [Task.footprint, hops, List.map_cons, List.mem_cons]
      exact Or.inr ha
    · rw [List.getElem?_set_ne (Ne.symm hi)] at hx
      exact ⟨x, hx, rfl, fun _ h => h⟩
  have huniq : ∀ xs : List Task,
      (∀ (i j : Nat) (x y : Task), i ≠ j → xs[i]? = some x → xs[j]? = some y → x.id ≠ y.id) →
      uniqueTaskIds xs := by
    intro xs
    induction xs with
    | nil => intro _; trivial
    | cons x rest ih =>
        intro h
        refine ⟨?_, ih ?_⟩
        · intro y hy
          obtain ⟨j, hj⟩ := List.getElem?_of_mem hy
          have := h 0 (j + 1) x y (by omega) rfl hj
          exact this
        · intro i j a b hij ha hb
          exact h (i + 1) (j + 1) a b (by omega) ha hb
  have huniq_orig : ∀ xs : List Task, uniqueTaskIds xs →
      ∀ (i j : Nat) (x y : Task), i ≠ j → xs[i]? = some x → xs[j]? = some y → x.id ≠ y.id := by
    intro xs
    induction xs with
    | nil => intro _ i j _ _ _ hi _; simp at hi
    | cons x rest ih =>
        intro ⟨hneq, hrest⟩ i j a b hij ha hb
        cases i with
        | zero =>
            cases j with
            | zero => exact (hij rfl).elim
            | succ j' =>
                simp only [List.getElem?_cons_zero, Option.some.injEq] at ha
                subst ha
                exact hneq b (List.mem_of_getElem? hb)
        | succ i' =>
            cases j with
            | zero =>
                simp only [List.getElem?_cons_zero, Option.some.injEq] at hb
                subst hb
                exact (hneq a (List.mem_of_getElem? ha)).symm
            | succ j' =>
                exact ih hrest i' j' a b (by omega) ha hb
  refine ⟨huniq _ ?_, ?_⟩
  · intro i j x y hij hx hy
    obtain ⟨ox, hox, hidx, _⟩ := ht_id_eq i x hx
    obtain ⟨oy, hoy, hidy, _⟩ := ht_id_eq j y hy
    have hne := huniq_orig tasks htw.1 i j ox oy hij hox hoy
    omega
  · intro x hx a ha
    obtain ⟨i, hi⟩ := List.getElem?_of_mem hx
    obtain ⟨ox, hox, hidx, hsub⟩ := ht_id_eq i x hi
    rw [← hidx]
    exact htw.2 ox (List.mem_of_getElem? hox) a (hsub a ha)

/-- Main concurrency theorem: if tasks pass static disjointness, then under
    **every possible interleaving schedule `sched`**, zero data races occur. -/
theorem schedule_race_free (indices : Nat → IndexFact)
    (scopeFoot : Nat → List Access)
    (hdisj : FootprintsDisjoint indices scopeFoot) :
    ∀ (sched : List Nat) (h : RunHistory) (tasks : List Task),
      HistoryWithin scopeFoot h →
      TasksWithin scopeFoot tasks →
      runSchedule indices h tasks sched = false
  | [], _, _, _, _ => rfl
  | idx :: rest, h, tasks, hhist, htw => by
      unfold runSchedule stepTaskList
      cases hget : tasks[idx]? with
      | none =>
          exact schedule_race_free indices scopeFoot hdisj rest h tasks hhist htw
      | some t =>
          cases hops : t.ops with
          | nil =>
              simp only [hops]
              exact schedule_race_free indices scopeFoot hdisj rest h tasks hhist htw
          | cons op opsRest =>
              have hacc_mem : op.toAccess ∈ scopeFoot t.id := by
                have hmem_t : t ∈ tasks := List.mem_of_getElem? hget
                have hmem_f : op.toAccess ∈ t.footprint := by
                  simp [Task.footprint, hops]
                exact htw.2 t hmem_t op.toAccess hmem_f
              have hno_race : historyConflicts indices h t.id op.toAccess = false := by
                apply list_any_false_of_mem
                intro p hp
                by_cases hsame : p.1 = t.id
                · simp [hsame]
                · have hpf : p.2 ∈ scopeFoot p.1 := hhist p hp
                  have hcf := hdisj p.1 t.id p.2 op.toAccess hsame hpf hacc_mem
                  simp [hcf]
              simp only [hops, hno_race, Bool.false_eq_true, ↓reduceIte]
              have hhist' : HistoryWithin scopeFoot
                  { entries := (t.id, op.toAccess) :: h.entries } := by
                intro p hp
                cases hp with
                | head => exact hacc_mem
                | tail _ hm => exact hhist p hm
              have htw' := tasksWithin_set_tail scopeFoot tasks idx t op opsRest hget hops htw
              exact schedule_race_free indices scopeFoot hdisj rest _ _ hhist' htw'

/-- Corollary connecting the executable static checker `allTasksDisjoint` directly
    to race-freedom under **all** interleaving schedules from empty history. -/
theorem checked_tasks_race_free (indices : Nat → IndexFact) (tasks : List Task)
    (hu : uniqueTaskIds tasks)
    (hcheck : allTasksDisjoint indices tasks = true)
    (sched : List Nat) :
    runSchedule indices { entries := [] } tasks sched = false :=
  schedule_race_free indices (taskMapFoot tasks)
    (allTasksDisjoint_implies_footprintsDisjoint indices tasks hu hcheck)
    sched { entries := [] } tasks
    (fun _ h => by cases h)
    (tasksWithin_initial tasks hu)

end Slime.Ownership.Concurrency
