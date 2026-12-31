module
prelude
public import Expected
import Anneal.MirWp.Execution
import Init.Data.BitVec.Bootstrap
import Init.Data.Int.Order

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

-- INCLUDE Operation

-- INCLUDE Assign

private theorem run (x : Source) :
    wpProg entry 5 (input x) (fun out => out = result x) := by
  let val : LocalSlot := .immediate (some (argument x))
  let empty : LocalSlot := .immediate none
  let ret : LocalSlot := .immediate (some (output x))
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val, .dead]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [argument x] [sourceTy] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have copy : evalStep entry 0 (mkState 0 1 [empty, val, empty]) =
      .step (mkState 0 2 [empty, val, val]) :=
    assign (mid := [empty, val, empty]) 2 sourceTy
      (.use (.copy ⟨1, []⟩)) (argument x) rfl rfl rfl rfl (valid x) rfl rfl
  have compute : evalStep entry 0 (mkState 0 2 [empty, val, val]) =
      .step (mkState 0 3 [ret, val, empty]) :=
    assign (mid := [empty, val, empty]) 0 resultTy operation
      (output x) rfl rfl rfl (calculate x) rfl rfl rfl
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := mkState 0 1 [empty, val, empty]) rfl
  apply stepV1_exec_step copy
  apply stepV1_exec_step compute
  apply stepV1_exec_step (s' := mkState 0 4 [ret, val, .dead]) rfl
  rfl

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro args h _
      change checkArgsMatch args [sourceTy] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨x, hx⟩ := canonical va
      rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
      exact (spec_and_behavior_of_wp_eq (run x)).1
    | succ id => cases found
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x
    have h := spec_and_behavior_of_wp_eq (run x)
    exact ⟨h.2.2.2 _ (fulfills x), h.2.2.1, h.2.1, fulfills x⟩
end Proof
