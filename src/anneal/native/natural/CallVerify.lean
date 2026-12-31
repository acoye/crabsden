    intro x
    have stricter : x.toNat < x.toNat + __DELTA__ :=
      Nat.lt_add_of_pos_right (by decide)
    exact ⟨guardedHelper x _ stricter, below (run x) stricter⟩
