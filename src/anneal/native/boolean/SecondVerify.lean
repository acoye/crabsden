public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safeHelper h⟩
    | succ _ => cases found
  · exact ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl, rfl⟩, guard⟩
