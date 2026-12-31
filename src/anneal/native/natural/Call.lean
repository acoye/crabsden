  ∀ x : BitVec 8,
    returnsBelow (entryProgForBody p 1) (input x) x (x.toNat + __DELTA__) ∧
    returnsBelow (entryProgForBody p 0) (input x) x (x.toNat + __DELTA__)
