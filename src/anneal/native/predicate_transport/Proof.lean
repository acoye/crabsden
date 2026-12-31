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
private theorem run (x : BitVec 8) :
    wpProg entry 2 (input x) (fun out => out = result x) := by
  let val : LocalSlot := .immediate (some (byte x))
  let empty : LocalSlot := .immediate none
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have copy : evalStep entry 0 (mkState 0 0 [empty, val]) =
      .step (mkState 0 1 [val, val]) := by
    exact assign (mid := [empty, val]) 0 (.int .i8 false)
      (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step copy
  rfl

private def witness (a : Nat) : Transport a a := fun _ h => h

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro args h _
      change checkArgsMatch args [.int .i8 false] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨x, hx⟩ := canonical va
      rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
      exact (spec_and_behavior_of_wp_eq (run x)).1
    | succ id => cases found
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x
    have h := spec_and_behavior_of_wp_eq (run x)
    have hp : preserves x (result x) := ⟨x, rfl, rfl, ⟨witness x.toNat⟩⟩
    exact ⟨h.2.2.2 _ hp, h.2.2.1, h.2.1, hp⟩
end Proof
