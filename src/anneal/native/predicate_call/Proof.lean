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

-- INCLUDE Direct

-- INCLUDE Safe

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    match id with
    | 0 =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe run h⟩
    | 1 =>
      have same : Captured.body_1 = body := Option.some.inj found
      subst body
      exact ⟨rfl, rfl, fun _ h _ => safe runHelper h⟩
    | _ + 2 => cases found
  · refine ⟨⟨Captured.body_0, Captured.body_1, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x P witness
    have h := spec_and_behavior_of_wp_eq (run x)
    have hp : preserves x P (result x) := ⟨x, rfl, rfl, ⟨witness⟩⟩
    exact ⟨h.2.2.2 _ hp, h.2.2.1, h.2.1, hp⟩
end Proof
