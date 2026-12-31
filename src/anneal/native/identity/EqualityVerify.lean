  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x
    refine ⟨rfl, ?_⟩
    intro wanted guard
    have post : ensuresEq wanted (result x) := ⟨x, rfl, guard⟩
    have h := spec_and_behavior_of_wp_eq (run x)
    exact ⟨h.2.2.2 _ post, h.2.2.1, h.2.1, post⟩
end Proof
