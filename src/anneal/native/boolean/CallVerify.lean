private noncomputable def entry := entryProgForBody Captured.program 0

private theorem run (x : Bool) :
    wpProg entry 7 (input x) (fun out => out = result x) := by
  apply wpProg_of_execProg
  cases x <;> rfl

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    match id with
    | 0 =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro args h _
      change checkArgsMatch args [.bool] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨x, hx⟩ := checkVal_bool_iff.mp va
      rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
      exact (spec_and_behavior_of_wp_eq (run x)).1
    | 1 =>
      have same : Captured.body_1 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safeHelper h⟩
    | _ + 2 => cases found
  · refine ⟨⟨Captured.body_0, Captured.body_1, _, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl,
        rfl, rfl⟩, rfl, guard, ?_⟩
    intro x
    have h := spec_and_behavior_of_wp_eq (run x)
    exact ⟨h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩
