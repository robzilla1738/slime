/-!
Core Slime ownership core for E05.

This is a self-contained Lean 4 development (core Lean only, no Mathlib) for
the two rules the E05 experiment studies:

* unique ownership and moves: an owned value lives in one variable, moving it
  clears the source binding, and moving/mutating/freeing a region is refused
  while a live view loan refers to that region;
* one kind of view: a shared, immutable view whose sources are owner regions
  tagged with the memory generation observed at creation.  Storing a view in
  a mutable container extends the receiver's stored-source list.  Reading a
  view or container element requires every source generation to still be the
  current generation of a live region.

The file was built from clean in E05 with the already-installed Lean 4.33.1
toolchain (see lean-toolchain and verify_lean.sh); the build has no warnings
and the final audit covers all eight theorems.  It uses no escape hatches.
-/

namespace Slime.E05

abbrev Var := Nat
abbrev Region := Nat

/-- Runtime memory: which regions are live and their current generation. -/
structure Memory where
  live : Region → Bool
  gen : Region → Nat

def Memory.setLive (m : Memory) (r : Region) (b : Bool) : Memory :=
  { m with live := fun x => if x = r then b else m.live x }

def Memory.setGen (m : Memory) (r : Region) (n : Nat) : Memory :=
  { m with gen := fun x => if x = r then n else m.gen x }

@[simp] theorem setLive_self (m : Memory) (r : Region) (b : Bool) :
    (m.setLive r b).live r = b := by simp [Memory.setLive]

@[simp] theorem setLive_other (m : Memory) (r x : Region) (b : Bool) (h : x ≠ r) :
    (m.setLive r b).live x = m.live x := by simp [Memory.setLive, h]

@[simp] theorem setGen_self (m : Memory) (r : Region) (n : Nat) :
    (m.setGen r n).gen r = n := by simp [Memory.setGen]

@[simp] theorem setGen_other (m : Memory) (r x : Region) (n : Nat) (h : x ≠ r) :
    (m.setGen r n).gen x = m.gen x := by simp [Memory.setGen, h]

/-- A binding is either unbound, owns one region, or holds a shared view with
    a list of possible `(region, generation)` sources. -/
inductive Binding where
  | unbound : Binding
  | owned (r : Region) : Binding
  | view (sources : List (Region × Nat)) : Binding

abbrev Env := Var → Binding

def Env.set (e : Env) (v : Var) (b : Binding) : Env :=
  fun x => if x = v then b else e x

@[simp] theorem env_set_self (e : Env) (v : Var) (b : Binding) :
    Env.set e v b v = b := by simp [Env.set]

@[simp] theorem env_set_other (e : Env) (v x : Var) (b : Binding) (h : x ≠ v) :
    Env.set e v b x = e x := by simp [Env.set, h]

/-- Sources stored inside a mutable container (for example `Vec<str>`). -/
abbrev Stored := Region → List (Region × Nat)

def Stored.extend (s : Stored) (r : Region) (xs : List (Region × Nat)) : Stored :=
  fun x => if x = r then xs ++ s x else s x

@[simp] theorem stored_extend_self (s : Stored) (r : Region) (xs : List (Region × Nat)) :
    Stored.extend s r xs r = xs ++ s r := by simp [Stored.extend]

@[simp] theorem stored_extend_other (s : Stored) (r x : Region)
    (xs : List (Region × Nat)) (h : x ≠ r) :
    Stored.extend s r xs x = s x := by simp [Stored.extend, h]

/-- Boolean validity of one source `(region, generation)`. -/
def validSourceB (m : Memory) (p : Region × Nat) : Bool :=
  m.live p.1 && (m.gen p.1 == p.2)

/-- Boolean validity of a list of possible view sources. -/
def validSourcesB (m : Memory) (s : List (Region × Nat)) : Bool :=
  s.all (validSourceB m)

@[simp] theorem validSourcesB_nil (m : Memory) :
    validSourcesB m [] = true := rfl

@[simp] theorem validSourcesB_cons (m : Memory) (p : Region × Nat)
    (rest : List (Region × Nat)) :
    validSourcesB m (p :: rest) = (validSourceB m p && validSourcesB m rest) := by
  simp [validSourcesB]

@[simp] theorem validSourcesB_append (m : Memory) (a b : List (Region × Nat)) :
    validSourcesB m (a ++ b) = (validSourcesB m a && validSourcesB m b) := by
  simp [validSourcesB, List.all_append]

/-- Shared views are valid iff all of their possible sources are current. -/
def ValidSources (m : Memory) (s : List (Region × Nat)) : Prop :=
  validSourcesB m s = true

def ValidBinding (m : Memory) (b : Binding) : Prop :=
  match b with
  | Binding.unbound => True
  | Binding.owned r => m.live r = true
  | Binding.view s => ValidSources m s

/-- A view loan records the variable holding the view and its possible sources. -/
structure Loan where
  var : Var
  sources : List (Region × Nat)

def Loan.touches (l : Loan) (r : Region) : Bool :=
  l.sources.any (fun p => p.1 == r)

/-- No active loan mentions region `r`. -/
def noLoanFor (loans : List Loan) (r : Region) : Bool :=
  loans.all (fun l => !l.touches r)

@[simp] theorem noLoanFor_nil (r : Region) : noLoanFor [] r = true := rfl

@[simp] theorem noLoanFor_cons (l : Loan) (rest : List Loan) (r : Region) :
    noLoanFor (l :: rest) r = (!l.touches r && noLoanFor rest r) := by
  simp [noLoanFor]

/-- Static checker state: environment, memory, stored container sources and
    the ghost list of active view loans. -/
structure State where
  env : Env
  mem : Memory
  stored : Stored
  loans : List Loan

/-- Operational state ignores the ghost loans. -/
structure RState where
  env : Env
  mem : Memory
  stored : Stored

def State.runtime (st : State) : RState :=
  { env := st.env, mem := st.mem, stored := st.stored }

/-- Initial checker state: empty environment, dead regions, no stored views,
    and no active loans. -/
def init : State :=
  { env := fun _ => Binding.unbound
    mem := { live := fun _ => false, gen := fun _ => 0 }
    stored := fun _ => []
    loans := [] }

/-- Core statements: moves, borrows, view storage and reads, owner writes. -/
inductive Stmt where
  | drop (v : Var)
  | alloc (v r : Var)
  | borrow (dst owner : Var)
  | borrowView (dst src : Var)
  | storeView (container view : Var)
  | move (src dst : Var)
  | readVar (v : Var)
  | readElement (container : Var)
  | mutate (v : Var)
  | free (v : Var)

/-- Replace any existing loan for `v` with the loan implied by binding `b`. -/
def setLoanFor (loans : List Loan) (v : Var) (b : Binding) : List Loan :=
  let rest := loans.filter (fun l => l.var != v)
  match b with
  | Binding.view s => { var := v, sources := s } :: rest
  | _ => rest

/-- Update the ghost loan list for the bindings changed by a statement.
    Every accepted step keeps loans in step with live view bindings. -/
def adjustLoans (st : State) : Stmt → RState → List Loan
  | .drop v, r => setLoanFor st.loans v (r.env v)
  | .alloc v _, r => setLoanFor st.loans v (r.env v)
  | .borrow dst _, r => setLoanFor st.loans dst (r.env dst)
  | .borrowView dst _, r => setLoanFor st.loans dst (r.env dst)
  | .storeView _ _, _ => st.loans
  | .move src dst, r =>
      setLoanFor (setLoanFor st.loans src (r.env src)) dst (r.env dst)
  | .readVar _, _ => st.loans
  | .readElement _, _ => st.loans
  | .mutate _, _ => st.loans
  | .free v, r => setLoanFor st.loans v (r.env v)

@[simp] theorem adjustLoans_storeView (st : State) (r : RState) (c v : Var) :
    adjustLoans st (.storeView c v) r = st.loans := rfl

@[simp] theorem adjustLoans_readVar (st : State) (r : RState) (v : Var) :
    adjustLoans st (.readVar v) r = st.loans := rfl

@[simp] theorem adjustLoans_readElement (st : State) (r : RState) (v : Var) :
    adjustLoans st (.readElement v) r = st.loans := rfl

@[simp] theorem adjustLoans_mutate (st : State) (r : RState) (v : Var) :
    adjustLoans st (.mutate v) r = st.loans := rfl

/-- Operational semantics: performs the same memory operations but faults on
    reading a dead/mutated view and does not consult the static loan list. -/
def execStmt : RState → Stmt → Option RState
  | st, .drop v =>
      some { st with env := Env.set st.env v Binding.unbound }
  | st, .alloc v r =>
      if st.mem.live r then none
      else some { st with
        env := Env.set st.env v (Binding.owned r)
        mem := (st.mem.setLive r true).setGen r 0 }
  | st, .borrow dst owner =>
      match st.env owner with
      | Binding.owned r =>
          if st.mem.live r then
            some { st with env := Env.set st.env dst (Binding.view [(r, st.mem.gen r)]) }
          else none
      | _ => none
  | st, .borrowView dst src =>
      match st.env src with
      | Binding.view s =>
          if validSourcesB st.mem s then
            some { st with env := Env.set st.env dst (Binding.view s) }
          else none
      | _ => none
  | st, .storeView container view =>
      match st.env container, st.env view with
      | Binding.owned rc, Binding.view s =>
          if st.mem.live rc && validSourcesB st.mem s then
            some { st with stored := Stored.extend st.stored rc s }
          else none
      | _, _ => none
  | st, .move src dst =>
      match st.env src, st.env dst with
      | Binding.owned r, Binding.unbound =>
          if st.mem.live r then
            some { st with
              env := Env.set (Env.set st.env src Binding.unbound) dst (Binding.owned r)
              mem := st.mem.setGen r (st.mem.gen r + 1) }
          else none
      | _, _ => none
  | st, .readVar v =>
      match st.env v with
      | Binding.owned r => if st.mem.live r then some st else none
      | Binding.view s => if validSourcesB st.mem s then some st else none
      | Binding.unbound => none
  | st, .readElement container =>
      match st.env container with
      | Binding.owned rc =>
          if st.mem.live rc && validSourcesB st.mem (st.stored rc) then some st else none
      | _ => none
  | st, .mutate v =>
      match st.env v with
      | Binding.owned r =>
          if st.mem.live r then
            some { st with mem := st.mem.setGen r (st.mem.gen r + 1) }
          else none
      | _ => none
  | st, .free v =>
      match st.env v with
      | Binding.owned r =>
          if st.mem.live r then
            some { st with
              env := Env.set st.env v Binding.unbound
              mem := (st.mem.setLive r false).setGen r (st.mem.gen r + 1) }
          else none
      | _ => none

/-- Static guard for moves, mutations and frees: no active view loan may
    mention the owner region.  Reads and stores are checked against current
    memory by the operational step below. -/
def staticGuard (st : State) : Stmt → Bool
  | .move src dst =>
      match st.env src, st.env dst with
      | Binding.owned r, Binding.unbound => noLoanFor st.loans r
      | _, _ => false
  | .mutate v | .free v =>
      match st.env v with
      | Binding.owned r => noLoanFor st.loans r
      | _ => false
  | _ => true

def liftRuntime (st : State) (s : Stmt) (r : RState) : State :=
  { env := r.env, mem := r.mem, stored := r.stored, loans := adjustLoans st s r }

/-- Static Core Slime checker: a step is accepted only when the static ownership
    guard permits it and the operational step does not fault. -/
def checkStmt (st : State) (s : Stmt) : Option State :=
  if staticGuard st s then
    match execStmt st.runtime s with
    | none => none
    | some r => some (liftRuntime st s r)
  else none

/-- The checker only admits steps that the operational semantics can run. -/
theorem checkStmt_sound (st : State) (s : Stmt) (st' : State)
    (h : checkStmt st s = some st') :
    execStmt st.runtime s = some st'.runtime := by
  unfold checkStmt at h
  by_cases hg : staticGuard st s = true
  · simp [hg] at h
    cases hr : execStmt st.runtime s with
    | none => simp [hr] at h
    | some r =>
        simp [hr] at h
        subst h
        simp [State.runtime, liftRuntime]
  · simp [hg] at h

/-- A read of a stale view is refused by the checker. -/
theorem stale_read_rejected (st : State) (v : Var) (s : List (Region × Nat))
    (henv : st.env v = Binding.view s) (hbad : validSourcesB st.mem s = false) :
    checkStmt st (.readVar v) = none := by
  simp [checkStmt, staticGuard, execStmt, State.runtime, henv, hbad]

/-- Storing a view into a container extends the container's stored sources by
    exactly the view's possible sources. -/
theorem storeView_extends (st : State) (c v : Var) (rc : Region)
    (s : List (Region × Nat))
    (hc : st.env c = Binding.owned rc) (hv : st.env v = Binding.view s)
    (hlive : st.mem.live rc = true) (hvalid : validSourcesB st.mem s = true) :
    checkStmt st (.storeView c v) =
      some { st with stored := Stored.extend st.stored rc s } := by
  simp [checkStmt, staticGuard, execStmt, liftRuntime, State.runtime, hc, hv, hlive, hvalid]

/-- Every active loan for a variable covers the sources of its view binding. -/
def LoansMatch (st : State) : Prop :=
  ∀ v s, st.env v = Binding.view s →
    ∃ l ∈ st.loans, l.var = v ∧ l.sources = s

theorem mem_setLoanFor_self (loans : List Loan) (v : Var) (s : List (Region × Nat)) :
    { var := v, sources := s } ∈ setLoanFor loans v (Binding.view s) := by
  simp [setLoanFor]

theorem mem_setLoanFor_of_ne (loans : List Loan) (v : Var) (b : Binding) (l : Loan)
    (hl : l ∈ loans) (hne : l.var ≠ v) :
    l ∈ setLoanFor loans v b := by
  have hf : l ∈ loans.filter (fun x => x.var != v) := by
    rw [List.mem_filter]
    exact ⟨hl, by simp [hne]⟩
  cases b with
  | view s => simp [setLoanFor, hf]
  | unbound => simpa [setLoanFor] using hf
  | owned r => simpa [setLoanFor] using hf

theorem loansMatch_set (st : State) (hmatch : LoansMatch st) (v : Var) (b : Binding) :
    LoansMatch { st with
      env := Env.set st.env v b
      loans := setLoanFor st.loans v b } := by
  intro x s hx
  by_cases hxv : x = v
  · subst hxv
    have hb : b = Binding.view s := by
      simpa [Env.set] using hx
    subst hb
    exact ⟨{ var := x, sources := s }, mem_setLoanFor_self st.loans x s, rfl, rfl⟩
  · have hxold : st.env x = Binding.view s := by
      simpa [Env.set, hxv] using hx
    rcases hmatch x s hxold with ⟨l, hlmem, hlv, hls⟩
    have hne : l.var ≠ v := by
      rw [hlv]
      exact hxv
    exact ⟨l, mem_setLoanFor_of_ne st.loans v b l hlmem hne, hlv, hls⟩

theorem loansMatch_set_two (st : State) (hmatch : LoansMatch st)
    (v w : Var) (b c : Binding) :
    LoansMatch { st with
      env := Env.set (Env.set st.env v b) w c
      loans := setLoanFor (setLoanFor st.loans v b) w c } := by
  let st1 : State :=
    { st with env := Env.set st.env v b, loans := setLoanFor st.loans v b }
  have h1 : LoansMatch st1 := loansMatch_set st hmatch v b
  have h2 : LoansMatch { st1 with
      env := Env.set st1.env w c
      loans := setLoanFor st1.loans w c } := loansMatch_set st1 h1 w c
  simpa [st1] using h2

theorem loansMatch_init : LoansMatch init := by
  intro v s h
  simp [init] at h

theorem checkStmt_loansMatch (st : State) (s : Stmt) (st' : State)
    (hmatch : LoansMatch st) (h : checkStmt st s = some st') :
    LoansMatch st' := by
  unfold checkStmt at h
  by_cases hg : staticGuard st s = true
  · simp [hg] at h
    cases hr : execStmt st.runtime s with
    | none => simp [hr] at h
    | some rs =>
        simp [hr] at h
        subst h
        cases s with
        | drop v =>
            have he : rs.env = Env.set st.env v Binding.unbound := by
              simp [execStmt, State.runtime] at hr
              cases hr
              rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using
              loansMatch_set st hmatch v Binding.unbound
        | alloc v reg =>
            have he : rs.env = Env.set st.env v (Binding.owned reg) := by
              cases hl : st.mem.live reg <;> simp [execStmt, State.runtime, hl] at hr
              cases hr
              rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using
              loansMatch_set st hmatch v (Binding.owned reg)
        | borrow dst owner =>
            have he : ∃ src, rs.env = Env.set st.env dst (Binding.view src) := by
              cases ho : st.env owner with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | view vs => simp [execStmt, State.runtime, ho] at hr
              | owned reg =>
                  cases hl : st.mem.live reg <;> simp [execStmt, State.runtime, ho, hl] at hr
                  exact ⟨[(reg, st.mem.gen reg)], by cases hr; rfl⟩
            rcases he with ⟨src, he⟩
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using
              loansMatch_set st hmatch dst (Binding.view src)
        | borrowView dst srcv =>
            have he : ∃ src, rs.env = Env.set st.env dst (Binding.view src) := by
              cases ho : st.env srcv with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | owned reg => simp [execStmt, State.runtime, ho] at hr
              | view src =>
                  cases hv : validSourcesB st.mem src <;>
                    simp [execStmt, State.runtime, ho, hv] at hr
                  exact ⟨src, by cases hr; rfl⟩
            rcases he with ⟨src, he⟩
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using
              loansMatch_set st hmatch dst (Binding.view src)
        | storeView container view =>
            have he : rs.env = st.env := by
              cases hc : st.env container with
              | unbound => simp [execStmt, State.runtime, hc] at hr
              | owned rc =>
                  cases hv : st.env view with
                  | unbound => simp [execStmt, State.runtime, hc, hv] at hr
                  | owned _ => simp [execStmt, State.runtime, hc, hv] at hr
                  | view s =>
                      cases hl : st.mem.live rc <;>
                        cases hvs : validSourcesB st.mem s <;>
                        simp [execStmt, State.runtime, hc, hv, hl, hvs] at hr
                      cases hr
                      rfl
              | view _ => simp [execStmt, State.runtime, hc] at hr
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using hmatch
        | move src dst =>
            have he : ∃ reg, src ≠ dst ∧ rs.env =
                Env.set (Env.set st.env src Binding.unbound) dst (Binding.owned reg) := by
              cases hs : st.env src with
              | unbound => simp [execStmt, State.runtime, hs] at hr
              | view _ => simp [execStmt, State.runtime, hs] at hr
              | owned reg =>
                  cases hd : st.env dst with
                  | owned _ => simp [execStmt, State.runtime, hs, hd] at hr
                  | view _ => simp [execStmt, State.runtime, hs, hd] at hr
                  | unbound =>
                      cases hl : st.mem.live reg <;>
                        simp [execStmt, State.runtime, hs, hd, hl] at hr
                      refine ⟨reg, ?_, by cases hr; rfl⟩
                      intro hsame
                      subst hsame
                      rw [hs] at hd
                      cases hd
            rcases he with ⟨reg, hne, he'⟩
            -- after the move, rs.env src is unbound and rs.env dst is owned reg
            simpa [LoansMatch, liftRuntime, adjustLoans, he', Env.set, hne] using
              (loansMatch_set_two st hmatch src dst Binding.unbound (Binding.owned reg))
        | readVar v =>
            have he : rs.env = st.env := by
              cases ho : st.env v with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | owned reg =>
                  cases hl : st.mem.live reg <;>
                    simp [execStmt, State.runtime, ho, hl] at hr
                  cases hr; rfl
              | view src =>
                  cases hv : validSourcesB st.mem src <;>
                    simp [execStmt, State.runtime, ho, hv] at hr
                  cases hr; rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using hmatch
        | readElement container =>
            have he : rs.env = st.env := by
              cases ho : st.env container with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | view _ => simp [execStmt, State.runtime, ho] at hr
              | owned reg =>
                  cases hl : st.mem.live reg <;>
                    simp [execStmt, State.runtime, ho, hl] at hr
                  cases hv : validSourcesB st.mem (st.stored reg) <;>
                    simp [hv] at hr
                  cases hr; rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using hmatch
        | mutate v =>
            have he : rs.env = st.env := by
              cases ho : st.env v with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | view _ => simp [execStmt, State.runtime, ho] at hr
              | owned reg =>
                  cases hl : st.mem.live reg <;>
                    simp [execStmt, State.runtime, ho, hl] at hr
                  cases hr; rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using hmatch
        | free v =>
            have he : rs.env = Env.set st.env v Binding.unbound := by
              cases ho : st.env v with
              | unbound => simp [execStmt, State.runtime, ho] at hr
              | view _ => simp [execStmt, State.runtime, ho] at hr
              | owned reg =>
                  cases hl : st.mem.live reg <;>
                    simp [execStmt, State.runtime, ho, hl] at hr
                  cases hr; rfl
            simpa [LoansMatch, liftRuntime, adjustLoans, he] using
              loansMatch_set st hmatch v Binding.unbound
  · simp [hg] at h

/-- With matching loans, no-loan-for-region implies no live view binding can
    mention that region. -/
theorem no_loan_means_no_view (st : State) (hmatch : LoansMatch st)
    (r : Region) (hnone : noLoanFor st.loans r = true)
    (v : Var) (s : List (Region × Nat)) (henv : st.env v = Binding.view s) :
    ∀ p ∈ s, p.1 ≠ r := by
  intro p hp heq
  obtain ⟨l, hlmem, _, hls⟩ := hmatch v s henv
  have ht : l.touches r = true := by
    apply List.any_eq_true.mpr
    refine ⟨p, ?_, ?_⟩
    · simpa [hls] using hp
    · simp [heq]
  have hfalse : l.touches r = false := by
    have hall := List.all_eq_true.mp hnone
    have := hall l hlmem
    simpa using this
  rw [ht] at hfalse
  cases hfalse

/-- A move while an active loan mentions the region is refused. -/
theorem move_blocked_by_loan (st : State) (src dst : Var) (r : Region)
    (hsrc : st.env src = Binding.owned r) (hdst : st.env dst = Binding.unbound)
    (hloan : noLoanFor st.loans r = false) :
    checkStmt st (.move src dst) = none := by
  simp [checkStmt, staticGuard, hsrc, hdst, hloan]

/-- An operational move bumps the moved region's generation. -/
theorem move_bumps_gen (st : State) (src dst : Var) (r : Region) (rs : RState)
    (hsrc : st.env src = Binding.owned r) (hdst : st.env dst = Binding.unbound)
    (hlive : st.mem.live r = true)
    (h : execStmt st.runtime (.move src dst) = some rs) :
    rs.mem.gen r = st.mem.gen r + 1 := by
  simp [execStmt, State.runtime, hsrc, hdst, hlive] at h
  cases h
  simp [Memory.setGen]

/-- With the loan invariant, a live view binding blocks moving its owner. -/
theorem move_blocked_by_live_view (st : State) (hmatch : LoansMatch st)
    (src dst v : Var) (r : Region) (s : List (Region × Nat))
    (hsrc : st.env src = Binding.owned r)
    (hdst : st.env dst = Binding.unbound)
    (hview : st.env v = Binding.view s)
    (hp : ∃ p ∈ s, p.1 = r) :
    checkStmt st (.move src dst) = none := by
  have hnone : noLoanFor st.loans r = false := by
    cases hnf : noLoanFor st.loans r with
    | false => rfl
    | true =>
        rcases hp with ⟨p, hp_mem, hp_eq⟩
        have hneq := no_loan_means_no_view st hmatch r hnf v s hview p hp_mem
        exact absurd hp_eq hneq
  simp [checkStmt, staticGuard, hsrc, hdst, hnone]

/-- A mutation while an active loan mentions the region is refused. -/
theorem mutate_blocked_by_loan (st : State) (v : Var) (r : Region)
    (henv : st.env v = Binding.owned r)
    (hloan : noLoanFor st.loans r = false) :
    checkStmt st (.mutate v) = none := by
  simp [checkStmt, staticGuard, henv, hloan]

/-- A free while an active loan mentions the region is refused. -/
theorem free_blocked_by_loan (st : State) (v : Var) (r : Region)
    (henv : st.env v = Binding.owned r)
    (hloan : noLoanFor st.loans r = false) :
    checkStmt st (.free v) = none := by
  simp [checkStmt, staticGuard, henv, hloan]

/-- Checking a whole program composes the single-step simulation. -/
def checkProgram : State → List Stmt → Option State
  | st, [] => some st
  | st, s :: rest =>
      match checkStmt st s with
      | none => none
      | some st1 => checkProgram st1 rest

def execProgram : RState → List Stmt → Option RState
  | st, [] => some st
  | st, s :: rest =>
      match execStmt st s with
      | none => none
      | some st1 => execProgram st1 rest

theorem checkProgram_loansMatch (st : State) (prog : List Stmt) (st' : State)
    (hmatch : LoansMatch st) (h : checkProgram st prog = some st') :
    LoansMatch st' := by
  induction prog generalizing st with
  | nil =>
      simp [checkProgram] at h
      subst h
      exact hmatch
  | cons s rest ih =>
      simp [checkProgram] at h
      cases hstep : checkStmt st s with
      | none => simp [hstep] at h
      | some st1 =>
          simp [hstep] at h
          exact ih st1 (checkStmt_loansMatch st s st1 hmatch hstep) h

theorem example_move_with_view_rejected :
    checkProgram init [.alloc 1 1, .borrow 2 1, .move 1 3, .readVar 2] = none := by
  rfl

theorem checkProgram_sound (st : State) (prog : List Stmt) (st' : State)
    (h : checkProgram st prog = some st') :
    execProgram st.runtime prog = some st'.runtime := by
  induction prog generalizing st with
  | nil =>
      simp [checkProgram] at h
      subst h
      rfl
  | cons s rest ih =>
      simp [checkProgram] at h
      cases hstep : checkStmt st s with
      | none => simp [hstep] at h
      | some st1 =>
          simp [hstep] at h
          have hsound := checkStmt_sound st s st1 hstep
          simp [execProgram, hsound]
          exact ih st1 h

end Slime.E05
