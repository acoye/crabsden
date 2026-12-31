public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    match id with
    | 0 =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe run h⟩
    | 1 =>
      have same : Captured.body_1 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe runHelper h⟩
    | _ + 2 => cases found
  · refine ⟨⟨Captured.body_0, Captured.body_1, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩, ?_⟩
    refine ⟨guardedHelper, ?_⟩
-- INCLUDE Discharge
