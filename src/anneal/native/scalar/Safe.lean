private theorem safe {p : Program} {fuel : Nat} {args : List Val}
    (execution : ∀ x, wpProg p fuel (input x) (fun out => out = result x))
    (h : checkArgsMatch args [.int .i8 false] = true) :
    WellFormed p { args := args } := by
  let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
  let ⟨x, hx⟩ := canonical va
  rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
  exact (spec_and_behavior_of_wp_eq (execution x)).1
