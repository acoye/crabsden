private theorem invoke :
    wpProg entry 17 start (fun out => out = result initial) := by
  apply wpProg_of_execProg
  rfl

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    match id with
    | 0 =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro args h _
      cases args with
      | nil => exact (spec_and_behavior_of_wp_eq invoke).1
      | cons _ _ => cases h
    | 1 =>
      have same : Captured.body_1 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe run h⟩
    | 2 =>
      have same : Captured.body_2 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe runHelper h⟩
    | _ + 3 => cases found
  · refine ⟨⟨Captured.body_0, Captured.body_1, Captured.body_2, rfl, rfl, rfl,
        rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩, guardedHelper, ?_, by decide, rfl,
        below invoke (by decide)⟩
-- INCLUDE Discharge
