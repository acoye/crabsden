  ∀ (x : BitVec 8) (limit : Nat), x.toNat < limit →
    returnsBelow (entryProgForBody p __LEAF__) (input x) x limit ∧
    returnsBelow (entryProgForBody p __LEAF__) (input x) x (limit + __DELTA__) ∧
    returnsBelow (entryProgForBody p __RELAY__) (input x) x (limit + __DELTA__)
