private noncomputable def helper := entryProgForBody Captured.program __LEAF__

private def slot (x : BitVec 8) : LocalSlot := .immediate (some (byte x))

private def empty : LocalSlot := .immediate none

private theorem write (x : BitVec 8) (tail : List LocalSlot) :
    writePlace (empty :: tail) entryMemory 0 (.int .i8 false) (byte x) =
      .ok (slot x :: tail, entryMemory) := by
  unfold writePlace
  rw [valid]
  rfl

-- The helper writes its return slot in the same way when entered directly
-- and when executing with a pending caller frame.
private noncomputable def active (x : BitVec 8) (dst : Option Place) (target : Option BasicBlockId)
    (rest : List FrameState) (index : Nat) (ret : LocalSlot) : State :=
  { frames := { defId := __LEAF__, blockIdx := 0, stmtIdx := index, locals := [ret, slot x],
                retDst? := dst, retTarget? := target } :: rest
    callerMem := ⟨[]⟩
    mem := entryMemory }

private theorem copy (x : BitVec 8) (dst : Option Place) (target : Option BasicBlockId)
    (rest : List FrameState) (p : Program) (hp : p.bodies = [__BODIES__]) :
    evalStep p 0 (active x dst target rest 0 empty) =
      .step (active x dst target rest 1 (slot x)) := by
  unfold evalStep active activeFrameBody
  dsimp only
  rw [hp]
  change attachCallers rest
    (evalStatement Captured.body___LEAF__ _ entryMemory ⟨[]⟩
      (.assign ⟨0, []⟩ (.use (.copy ⟨1, []⟩)))) = _
  unfold evalStatement
  dsimp only
  rw [ite_bool_false (by rfl)]
  change attachCallers rest (match writePlace [empty, slot x] entryMemory 0 (.int .i8 false) (byte x) with
    | .error k => .fault k
    | .ok (ls, mem) => .step {
        frames := [{ defId := __LEAF__, blockIdx := 0, stmtIdx := 1, locals := ls,
                     retDst? := dst, retTarget? := target }]
        callerMem := ⟨[]⟩
        mem := mem }) = _
  rw [write]
  cases rest <;> rfl

private theorem runHelper (x : BitVec 8) :
    wpProg helper 2 (input x) (fun out => out = result x) := by
  have init : initState helper (input x) = .ok (mkState 0 0 [empty, slot x] __LEAF__) := by
    apply initState_eq_ok (body := Captured.body___LEAF__) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (copy x none none [] helper rfl)
  rfl
