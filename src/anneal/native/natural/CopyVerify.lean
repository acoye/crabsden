public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    match id with
    | 0 =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe runHelper h⟩
    | _ + 1 => cases found
  · exact ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl, rfl⟩, guardedHelper⟩
