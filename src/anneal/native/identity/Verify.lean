  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x
    have h := spec_and_behavior_of_wp_eq (run x)
    exact ⟨h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩
end Proof
