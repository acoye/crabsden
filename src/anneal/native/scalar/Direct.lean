private theorem run (x : BitVec 8) :
    wpProg entry 7 (input x) (fun out => out = result x) := by
  let val := slot x
  let caller : FrameState := { defId := 0, blockIdx := 0, stmtIdx := 2, locals := [empty, val, empty] }
  let callee := active x (some ⟨0, []⟩) (some 1) [caller]
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val, .dead]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have prepare : evalStep entry 0 (mkState 0 1 [empty, val, empty]) =
      .step (mkState 0 2 [empty, val, val]) :=
    assign (mid := [empty, val, empty]) 2 (.int .i8 false)
      (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
  have pop : evalStep entry 0 (callee 1 val) = .step (mkState 1 0 [val, val, empty]) := by
    change (match writePlace [empty, slot x, empty] entryMemory 0 (.int .i8 false) (byte x) with
      | .error k => StepResult.fault k
      | .ok (ls, mem) => .step (mkState 1 0 ls 0 mem)) = _
    rw [write]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := mkState 0 1 [empty, val, empty]) rfl
  apply stepV1_exec_step prepare
  apply stepV1_exec_step (s' := callee 0 empty) rfl
  apply stepV1_exec_step (copy x (some ⟨0, []⟩) (some 1) [caller] entry rfl)
  apply stepV1_exec_step pop
  apply stepV1_exec_step (s' := mkState 1 1 [val, val, .dead]) rfl
  rfl
