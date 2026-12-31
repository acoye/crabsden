    intro x limit guard
    have next : x.toNat < limit + __DELTA__ := Nat.lt_of_lt_of_le guard (Nat.le_add_right _ _)
    exact ⟨guardedHelper x _ guard, guardedHelper x _ next, below (run x) next⟩
