module
prelude
public import Expected
import Anneal.MirWp.Execution

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

private noncomputable def helper := entryProgForBody Captured.program __HELPER__

-- Execution is defined even for inputs excluded by the source precondition.
private theorem runHelper (a b : Bool) :
    wpProg helper 2 (guardedInput a b) (fun out => out = result b) := by
  apply wpProg_of_execProg
  cases a <;> cases b <;> rfl

private theorem safeHelper {args : List Val} (h : checkArgsMatch args [.bool, .bool] = true) :
    WellFormed helper { args := args } := by
  let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
  let ⟨b, last, hb, vb, done⟩ := checkArgsMatch_cons_iff.mp tail
  let ⟨x, hx⟩ := checkVal_bool_iff.mp va
  let ⟨y, hy⟩ := checkVal_bool_iff.mp vb
  rw [ha, hb, checkArgsMatch_nil_iff.mp done, hx, hy]
  exact (spec_and_behavior_of_wp_eq (runHelper x y)).1

private theorem guard : guarded helper := by
  intro first second valid
  have eq : first = true := valid
  subst first
  have h := spec_and_behavior_of_wp_eq (runHelper true second)
  exact ⟨h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩

-- INCLUDE Verify
end Proof
