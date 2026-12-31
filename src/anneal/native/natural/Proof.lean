module
prelude
public import Expected
import Anneal.MirWp.Execution
import Init.Data.BitVec.Bootstrap

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

-- INCLUDE Unsigned

-- INCLUDE Assign

-- INCLUDE Helper

-- INCLUDE Safe

-- INCLUDE Caller

private theorem below {p : Program} {fuel : Nat} {q : Query} {x : BitVec 8} {limit : Nat}
    (execution : wpProg p fuel q (fun out => out = result x))
    (bound : x.toNat < limit) : returnsBelow p q x limit := by
  have h := spec_and_behavior_of_wp_eq execution
  have hp : bounded limit (result x) := ⟨x, rfl, bound⟩
  exact ⟨h.2.2.2 _ hp, h.2.2.1, h.2.2.2 _ rfl, h.2.1, hp⟩

private theorem guardedHelper : guarded helper := by
  intro x limit guard
  exact below (runHelper x) guard

-- INCLUDE Verify
end Proof
