module
prelude
public import Expected
import Anneal.MirWp.Core

namespace Proof

open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp

-- One assignment to the return place, then the return terminator.
private theorem total : Spec.contract Captured.program := by
  have run : execProg (entryProgForBody Captured.program 0) 2 Spec.call
      (fun out => out = Spec.result) := rfl
  have h := spec_and_behavior_of_wp_eq (wpProg_of_execProg run)
  exact ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, total⟩
  intro id body found
  cases id with
  | succ _ => cases found
  | zero =>
    have eq : Captured.body_0 = body := Option.some.inj found
    subst body
    refine ⟨found, rfl, ?_⟩
    intro args valid _
    cases args with
    | nil => exact total.2.1.1
    | cons _ _ => cases valid

end Proof
