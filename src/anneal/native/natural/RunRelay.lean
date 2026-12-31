private noncomputable def relay := entryProgForBody Captured.program __RELAY__

private theorem run (x : BitVec 8) :
    wpProg relay 15 (input x) (fun out => out = result x) := by
  let val := slot x
  let state := fun b i ls => mkState b i ls __RELAY__
  let a := [empty, val, empty, empty, LocalSlot.dead]
  let b := [empty, val, val, LocalSlot.dead, empty]
  let first : FrameState := { defId := __RELAY__, blockIdx := 0, stmtIdx := 3, locals := a }
  let second : FrameState := { defId := __RELAY__, blockIdx := 1, stmtIdx := 3, locals := b }
  let one := active x (some ⟨2, []⟩) (some 1) [first]
  let two := active x (some ⟨0, []⟩) (some 2) [second]
  have init : initState relay (input x) = .ok (state 0 0 [empty, val, .dead, .dead, .dead]) := by
    apply initState_eq_ok (body := Captured.body___RELAY__) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have prepare : evalStep relay 0 (state 0 2 a) =
      .step (state 0 3 [empty, val, empty, val, .dead]) := by
    change (match writePlace a entryMemory 3 (.int .i8 false) (byte x) with
      | .error k => StepResult.fault k
      | .ok (ls, mem) => .step (mkState 0 3 ls __RELAY__ mem)) = _
    unfold writePlace
    rw [valid]
    rfl
  have save : evalStep relay 0 (one 1 val) = .step (state 1 0 [empty, val, val, empty, .dead]) := by
    change (match writePlace a entryMemory 2 (.int .i8 false) (byte x) with
      | .error k => StepResult.fault k
      | .ok (ls, mem) => .step (mkState 1 0 ls __RELAY__ mem)) = _
    unfold writePlace
    rw [valid]
    rfl
  have resume : evalStep relay 0 (state 1 2 b) =
      .step (state 1 3 [empty, val, val, .dead, val]) := by
    change (match writePlace b entryMemory 4 (.int .i8 false) (byte x) with
      | .error k => StepResult.fault k
      | .ok (ls, mem) => .step (mkState 1 3 ls __RELAY__ mem)) = _
    unfold writePlace
    rw [valid]
    rfl
  have pop : evalStep relay 0 (two 1 val) = .step (state 2 0 [val, val, val, .dead, empty]) := by
    change (match writePlace [empty, val, val, .dead, empty] entryMemory 0 (.int .i8 false) (byte x) with
      | .error k => StepResult.fault k
      | .ok (ls, mem) => .step (mkState 2 0 ls __RELAY__ mem)) = _
    rw [write]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := state 0 1 [empty, val, empty, .dead, .dead]) rfl
  apply stepV1_exec_step (s' := state 0 2 a) rfl
  apply stepV1_exec_step prepare
  apply stepV1_exec_step (s' := one 0 empty) rfl
  apply stepV1_exec_step (copy x (some ⟨2, []⟩) (some 1) [first] relay rfl)
  apply stepV1_exec_step save
  apply stepV1_exec_step (s' := state 1 1 [empty, val, val, .dead, .dead]) rfl
  apply stepV1_exec_step (s' := state 1 2 b) rfl
  apply stepV1_exec_step resume
  apply stepV1_exec_step (s' := two 0 empty) rfl
  apply stepV1_exec_step (copy x (some ⟨0, []⟩) (some 2) [second] relay rfl)
  apply stepV1_exec_step pop
  apply stepV1_exec_step (s' := state 2 1 [val, val, val, .dead, .dead]) rfl
  apply stepV1_exec_step (s' := state 2 2 [val, val, .dead, .dead, .dead]) rfl
  rfl
