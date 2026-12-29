import CoreSlime

/-! Executable operational semantics for Core Slime.

The evaluator mirrors `formal/semantics/core_interp.py`: it has explicit
moves, owned buffers, live views with epochs, effects, checked traps and
scoped task joins.  Function calls use a bounded-free `partial` recursion
(programs in the agreement corpus are non-recursive and tiny).
-/

namespace CoreSlime

structure State where
  vars : List (String × Cell)
  bufs : List (Nat × Buf)
  nextId : Nat
  effects : List Effect
  deriving Repr

inductive Outcome where
  | ok (v : Val) (st : State)
  | trap (k : TrapKind) (st : State)
  deriving Repr

def emptyState : State := { vars := [], bufs := [], nextId := 0, effects := [] }

instance : Inhabited Outcome := ⟨Outcome.trap TrapKind.typeError emptyState⟩

def lookupCell (x : String) : List (String × Cell) → Option Cell
  | [] => none
  | (k, c) :: rest => if k = x then some c else lookupCell x rest

def replaceCell (x : String) (c : Cell) : List (String × Cell) → List (String × Cell)
  | [] => [(x, c)]
  | (k, old) :: rest =>
      if k = x then (k, c) :: rest else (k, old) :: replaceCell x c rest

def lookupBuf (id : Nat) : List (Nat × Buf) → Option Buf
  | [] => none
  | (k, b) :: rest => if k = id then some b else lookupBuf id rest

def replaceBuf (id : Nat) (b : Buf) : List (Nat × Buf) → List (Nat × Buf)
  | [] => [(id, b)]
  | (k, old) :: rest =>
      if k = id then (k, b) :: rest else (k, old) :: replaceBuf id b rest

def setVar (st : State) (x : String) (c : Cell) : State :=
  { st with vars := replaceCell x c st.vars }

def setBuf (st : State) (id : Nat) (b : Buf) : State :=
  { st with bufs := replaceBuf id b st.bufs }

def freeBuf (st : State) (id : Nat) : State :=
  match lookupBuf id st.bufs with
  | none => st
  | some b => setBuf st id (dropBuf b)

def dropCell (st : State) (c : Cell) : State :=
  match c with
  | Cell.value (Val.buf id) _ true _ => freeBuf st id
  | _ => st

def popScope (st : State) : State :=
  match st.vars with
  | [] => st
  | (_, c) :: rest =>
      let st' := dropCell st c
      { st' with vars := rest }

def dropAllVars (st : State) : State :=
  st.vars.foldl (fun s p => dropCell s p.2) st

def liveBuf (st : State) (id : Nat) : Option Buf :=
  match lookupBuf id st.bufs with
  | none => none
  | some b => if b.alive = true then some b else none

def readContainer (st : State) (v : Val) : Except TrapKind Buf :=
  match v with
  | Val.buf id =>
      match liveBuf st id with
      | some b => .ok b
      | none => .error TrapKind.useAfterFree
  | Val.view id epoch _ =>
      match lookupBuf id st.bufs with
      | none => .error TrapKind.useAfterFree
      | some b =>
          if b.alive != true then .error TrapKind.useAfterFree
          else if viewReadable b epoch then .ok b
          else .error TrapKind.staleView
  | _ => .error TrapKind.typeError

def popOutcome (st : State) (o : Outcome) : Outcome :=
  let st' := popScope st
  match o with
  | Outcome.ok v _ => Outcome.ok v st'
  | Outcome.trap k _ => Outcome.trap k st'

def valIsInt : Val → Option Int
  | Val.int n => some n
  | _ => none

def intToIndex (n : Int) : Option Nat :=
  if 0 ≤ n then some (Int.toNat n) else none

mutual

partial def evalExpr (prog : Program) (st : State) (e : Expr) : Outcome :=
  match e with
  | Expr.intLit n => Outcome.ok (Val.int n) st
  | Expr.boolLit b => Outcome.ok (Val.boolean b) st
  | Expr.var x =>
      match lookupCell x st.vars with
      | none => Outcome.trap TrapKind.unknownName st
      | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
      | some (Cell.value (Val.buf id) _ _ _) =>
          match lookupBuf id st.bufs with
          | none => Outcome.trap TrapKind.useAfterFree st
          | some b =>
              if b.alive = true then Outcome.ok (Val.buf id) st
              else Outcome.trap TrapKind.useAfterFree st
      | some (Cell.value v _ _ _) => Outcome.ok v st
  | Expr.doE es => evalDo prog st es
  | Expr.letE x mutable init body =>
      match evalExpr prog st init with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok v st1 =>
          let isBareBuf := match init with
            | Expr.var _ => match v with | Val.buf _ => true | _ => false
            | _ => false
          if isBareBuf then
            Outcome.trap TrapKind.typeError st1
          else
            let owns := match v with
              | Val.buf _ => true
              | _ => false
            let isBuf := match v with | Val.buf _ => true | _ => false
            let cell := Cell.value v mutable owns (owns && mutable && isBuf)
            let st2 := { st1 with vars := (x, cell) :: st1.vars }
            let res := evalExpr prog st2 body
            popOutcome st2 res
  | Expr.ifE cond thenE elseE =>
      match evalExpr prog st cond with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok (Val.boolean b) st1 =>
          if b then evalExpr prog st1 thenE else evalExpr prog st1 elseE
      | Outcome.ok _ st1 => Outcome.trap TrapKind.typeError st1
  | Expr.assertE cond =>
      match evalExpr prog st cond with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok (Val.boolean true) st1 => Outcome.ok Val.unit st1
      | Outcome.ok _ st1 => Outcome.trap TrapKind.assertFailed st1
  | Expr.bin op left right =>
      match evalExpr prog st left with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok lv st1 =>
          match evalExpr prog st1 right with
          | Outcome.trap k st2 => Outcome.trap k st2
          | Outcome.ok rv st2 =>
              match valIsInt lv, valIsInt rv with
              | some a, some b =>
                  match op with
                  | BinOp.add =>
                      match checkedAdd a b with
                      | some r => Outcome.ok (Val.int r) st2
                      | none => Outcome.trap TrapKind.overflow st2
                  | BinOp.sub =>
                      match checkedSub a b with
                      | some r => Outcome.ok (Val.int r) st2
                      | none => Outcome.trap TrapKind.overflow st2
                  | BinOp.mul =>
                      match checkedMul a b with
                      | some r => Outcome.ok (Val.int r) st2
                      | none => Outcome.trap TrapKind.overflow st2
                  | BinOp.div =>
                      if b = 0 then Outcome.trap TrapKind.divByZero st2
                      else if a = i32Min ∧ b = -1 then Outcome.trap TrapKind.overflow st2
                      else Outcome.ok (Val.int (Int.tdiv a b)) st2
                  | BinOp.eq => Outcome.ok (Val.boolean (a = b)) st2
                  | BinOp.lt => Outcome.ok (Val.boolean (a < b)) st2
                  | BinOp.le => Outcome.ok (Val.boolean (a ≤ b)) st2
              | _, _ => Outcome.trap TrapKind.typeError st2
  | Expr.bufNew =>
      let id := st.nextId
      let b : Buf := { elems := [], alive := true, epoch := 0 }
      Outcome.ok (Val.buf id) { st with bufs := (id, b) :: st.bufs, nextId := id + 1 }
  | Expr.len target =>
      match evalExpr prog st target with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok v st1 =>
          match readContainer st1 v with
          | .ok b => Outcome.ok (Val.int (Int.ofNat b.elems.length)) st1
          | .error k => Outcome.trap k st1
  | Expr.get target index =>
      match evalExpr prog st target with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok tv st1 =>
          match evalExpr prog st1 index with
          | Outcome.trap k st2 => Outcome.trap k st2
          | Outcome.ok iv st2 =>
              match readContainer st2 tv with
              | .error k => Outcome.trap k st2
              | .ok b =>
                  match valIsInt iv with
                  | none => Outcome.trap TrapKind.typeError st2
                  | some n =>
                      match intToIndex n with
                      | none => Outcome.trap TrapKind.bounds st2
                      | some idx =>
                          match b.elems[idx]? with
                          | some x => Outcome.ok (Val.int x) st2
                          | none => Outcome.trap TrapKind.bounds st2
  | Expr.set target index value =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
          | some cell0 =>
              match evalExpr prog st index with
              | Outcome.trap k st1 => Outcome.trap k st1
              | Outcome.ok iv st1 =>
                  match evalExpr prog st1 value with
                  | Outcome.trap k st2 => Outcome.trap k st2
                  | Outcome.ok vv st2 =>
                      match valIsInt iv, valIsInt vv with
                      | some idxInt, some newVal =>
                          match intToIndex idxInt with
                          | none => Outcome.trap TrapKind.bounds st2
                          | some idx =>
                              match cell0 with
                              | Cell.value (Val.buf id) mutable _ writable =>
                                  if !(mutable && writable) then
                                    Outcome.trap TrapKind.notMutable st2
                                  else
                                    match lookupBuf id st2.bufs with
                                    | none => Outcome.trap TrapKind.useAfterFree st2
                                    | some b =>
                                        match writeBuf b idx newVal with
                                        | none => Outcome.trap TrapKind.bounds st2
                                        | some (b', _) =>
                                            Outcome.ok Val.unit (setBuf st2 id b')
                              | Cell.value (Val.view id epoch .exclusive) mutable owns _ =>
                                  if !mutable then
                                    Outcome.trap TrapKind.notMutable st2
                                  else
                                    match readContainer st2 (Val.view id epoch .exclusive) with
                                    | .error k => Outcome.trap k st2
                                    | .ok b =>
                                        match writeBuf b idx newVal with
                                        | none => Outcome.trap TrapKind.bounds st2
                                        | some (b', newEpoch) =>
                                            let st3 := setBuf st2 id b'
                                            let st4 := setVar st3 x
                                              (Cell.value (Val.view id newEpoch .exclusive)
                                                mutable owns false)
                                            Outcome.ok Val.unit st4
                              | Cell.value (Val.view _ _ .shared) _ _ _ =>
                                  Outcome.trap TrapKind.exclusivity st2
                              | _ => Outcome.trap TrapKind.typeError st2
                      | _, _ => Outcome.trap TrapKind.typeError st2
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.push target value =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
          | some (Cell.value (Val.buf id) mutable _ writable) =>
              if !(mutable && writable) then
                Outcome.trap TrapKind.notMutable st
              else
                match liveBuf st id with
                | none => Outcome.trap TrapKind.useAfterFree st
                | some b =>
                    match evalExpr prog st value with
                    | Outcome.trap k st1 => Outcome.trap k st1
                    | Outcome.ok vv st1 =>
                        match valIsInt vv with
                        | none => Outcome.trap TrapKind.typeError st1
                        | some n =>
                            let b' := bumpBuf { b with elems := b.elems ++ [n] }
                            Outcome.ok Val.unit (setBuf st1 id b')
          | some _ => Outcome.trap TrapKind.typeError st
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.clear target =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
          | some (Cell.value (Val.buf id) mutable _ writable) =>
              if !(mutable && writable) then
                Outcome.trap TrapKind.notMutable st
              else
                match liveBuf st id with
                | none => Outcome.trap TrapKind.useAfterFree st
                | some b =>
                    let b' := bumpBuf { b with elems := [] }
                    Outcome.ok Val.unit (setBuf st id b')
          | some _ => Outcome.trap TrapKind.typeError st
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.view target =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
          | some (Cell.value (Val.buf id) _ _ _) =>
              match liveBuf st id with
              | none => Outcome.trap TrapKind.useAfterFree st
              | some b => Outcome.ok (Val.view id b.epoch .shared) st
          | some _ => Outcome.trap TrapKind.typeError st
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.mview target =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some (Cell.moved) => Outcome.trap TrapKind.useAfterMove st
          | some (Cell.value (Val.buf id) mutable _ writable) =>
              if !(mutable && writable) then
                Outcome.trap TrapKind.notMutable st
              else
                match liveBuf st id with
                | none => Outcome.trap TrapKind.useAfterFree st
                | some b => Outcome.ok (Val.view id b.epoch .exclusive) st
          | some _ => Outcome.trap TrapKind.typeError st
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.move target =>
      match target with
      | Expr.var x =>
          match lookupCell x st.vars with
          | none => Outcome.trap TrapKind.unknownName st
          | some c =>
              match takeCell c with
              | none =>
                  match c with
                  | Cell.moved => Outcome.trap TrapKind.useAfterMove st
                  | _ => Outcome.trap TrapKind.typeError st
              | some (v, c') =>
                  let st1 := setVar st x c'
                  match v with
                  | Val.buf id =>
                      match lookupBuf id st1.bufs with
                      | none => Outcome.trap TrapKind.useAfterFree st1
                      | some b =>
                          if b.alive != true then Outcome.trap TrapKind.useAfterFree st1
                          else Outcome.ok (Val.buf id) (setBuf st1 id (moveBuf b))
                  | _ => Outcome.trap TrapKind.typeError st1
      | _ => Outcome.trap TrapKind.typeError st
  | Expr.clock =>
      Outcome.ok (Val.int 7) { st with effects := Effect.clock :: st.effects }
  | Expr.tasks _limit spawns => evalSpawns prog st spawns 0
  | Expr.call name args => evalCall prog st name args

partial def evalDo (prog : Program) (st : State) : List Expr → Outcome
  | [] => Outcome.ok Val.unit st
  | [x] => evalExpr prog st x
  | x :: xs =>
      match evalExpr prog st x with
      | Outcome.trap k st1 => Outcome.trap k st1
      | Outcome.ok _ st1 => evalDo prog st1 xs

partial def evalSpawns (prog : Program) (st : State) (spawns : List Expr) (acc : Int) : Outcome :=
  match spawns with
  | [] => Outcome.ok (Val.int acc) st
  | e :: rest =>
      match evalExpr prog st e with
      | Outcome.trap _ st1 => Outcome.trap TrapKind.taskPanic st1
      | Outcome.ok v st1 =>
          match valIsInt v with
          | none => Outcome.trap TrapKind.typeError st1
          | some n =>
              match checkedAdd acc n with
              | some s => evalSpawns prog st1 rest s
              | none => Outcome.trap TrapKind.overflow st1

partial def bindArgs (prog : Program) (st : State) (params : List Param) (args : List Expr) :
    Except Outcome (List (String × Cell) × State) :=
  match params, args with
  | [], [] => .ok ([], st)
  | p :: ps, a :: as =>
      if p.mode = "read" then
        match a with
        | Expr.var x =>
            match lookupCell x st.vars with
            | none => .error (Outcome.trap TrapKind.unknownName st)
            | some (Cell.moved) => .error (Outcome.trap TrapKind.useAfterMove st)
            | some (Cell.value v _ _ _) =>
                match v with
                | Val.buf id =>
                    match liveBuf st id with
                    | none => .error (Outcome.trap TrapKind.useAfterFree st)
                    | some _ =>
                        match bindArgs prog st ps as with
                        | .error o => .error o
                        | .ok (cells, st1) =>
                            .ok ((p.name, Cell.value v false false false) :: cells, st1)
                | _ =>
                    match bindArgs prog st ps as with
                    | .error o => .error o
                    | .ok (cells, st1) =>
                        .ok ((p.name, Cell.value v false false false) :: cells, st1)
        | _ =>
            match evalExpr prog st a with
            | Outcome.trap k st1 => .error (Outcome.trap k st1)
            | Outcome.ok v st1 =>
                match bindArgs prog st1 ps as with
                | .error o => .error o
                | .ok (cells, st2) =>
                    .ok ((p.name, Cell.value v false false false) :: cells, st2)
      else if p.mode = "mut" then
        match a with
        | Expr.var x =>
            match lookupCell x st.vars with
            | none => .error (Outcome.trap TrapKind.unknownName st)
            | some (Cell.moved) => .error (Outcome.trap TrapKind.useAfterMove st)
            | some (Cell.value (Val.buf id) mutable _ writable) =>
                if !(mutable && writable) then
                  .error (Outcome.trap TrapKind.notMutable st)
                else
                  match liveBuf st id with
                  | none => .error (Outcome.trap TrapKind.useAfterFree st)
                  | some _ =>
                      match bindArgs prog st ps as with
                      | .error o => .error o
                      | .ok (cells, st1) =>
                          .ok ((p.name, Cell.value (Val.buf id) true false true) :: cells, st1)
            | some _ => .error (Outcome.trap TrapKind.typeError st)
        | _ => .error (Outcome.trap TrapKind.typeError st)
      else -- take
        match evalExpr prog st a with
        | Outcome.trap k st1 => .error (Outcome.trap k st1)
        | Outcome.ok v st1 =>
            match v with
            | Val.buf id =>
                match liveBuf st1 id with
                | none => .error (Outcome.trap TrapKind.useAfterFree st1)
                | some _ =>
                    match bindArgs prog st1 ps as with
                    | .error o => .error o
                    | .ok (cells, st2) =>
                        .ok ((p.name, Cell.value (Val.buf id) false true false) :: cells, st2)
            | _ => .error (Outcome.trap TrapKind.typeError st1)
  | _, _ => .error (Outcome.trap TrapKind.typeError st)

partial def evalCall (prog : Program) (st : State) (name : String) (args : List Expr) : Outcome :=
  match prog.findFunc name with
  | none => Outcome.trap TrapKind.missingFunc st
  | some f =>
      match bindArgs prog st f.params args with
      | .error o => o
      | .ok (cells, st1) =>
          let callerVars := st1.vars
          let st2 := { st1 with vars := cells }
          let res := evalExpr prog st2 f.body
          match res with
          | Outcome.ok v stF =>
              let stD := dropAllVars stF
              Outcome.ok v { stD with vars := callerVars }
          | Outcome.trap k stF =>
              let stD := dropAllVars stF
              Outcome.trap k { stD with vars := callerVars }

end

def evalProgram (prog : Program) (entry : String := "probe") : Outcome :=
  evalCall prog emptyState entry []

def trapName : TrapKind → String
  | TrapKind.overflow => "Overflow"
  | TrapKind.divByZero => "DivByZero"
  | TrapKind.bounds => "Bounds"
  | TrapKind.assertFailed => "AssertFailed"
  | TrapKind.useAfterMove => "UseAfterMove"
  | TrapKind.useAfterFree => "UseAfterFree"
  | TrapKind.staleView => "StaleView"
  | TrapKind.exclusivity => "Exclusivity"
  | TrapKind.notMutable => "NotMutable"
  | TrapKind.typeError => "TypeError"
  | TrapKind.taskPanic => "TaskPanic"
  | TrapKind.missingFunc => "UnknownFunction"
  | TrapKind.unknownName => "UnknownName"
  | TrapKind.stepLimit => "StepLimit"

def outcomeString : Outcome → String
  | Outcome.ok (Val.int n) _ => s!"ok:{n}"
  | Outcome.ok v _ => s!"ok:{repr v}"
  | Outcome.trap k _ => s!"trap:{trapName k}"

end CoreSlime
