module
prelude
public import Expected
import Anneal.MirWp.Execution
import Init.Data.BitVec.Bootstrap

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

-- INCLUDE Unsigned

-- INCLUDE Assign

-- Initialize one scalar argument, copy it into the return place and return.
private theorem run (x : BitVec __BITS__) :
    wpProg entry 2 (input x) (fun out => out = result x) := by
  let val : LocalSlot := .immediate (some (__ENCODE__ x))
  let empty : LocalSlot := .immediate none
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [__ENCODE__ x] [.int .__WIDTH__ false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have copy : evalStep entry 0 (mkState 0 0 [empty, val]) =
      .step (mkState 0 1 [val, val]) := by
    exact assign (mid := [empty, val]) 0 (.int .__WIDTH__ false)
      (.use (.copy ⟨1, []⟩)) (__ENCODE__ x) rfl rfl rfl rfl (valid x) rfl rfl
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step copy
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
      change checkArgsMatch args [.int .__WIDTH__ false] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨x, hx⟩ := canonical va
      rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
      exact (spec_and_behavior_of_wp_eq (run x)).1
    | succ id => cases found
-- INCLUDE Contract
