module
prelude
public import Expected
import Anneal.MirWp.Execution
import Init.Data.BitVec.Bootstrap
import Init.ByCases
import Init.Data.Int.Order

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

-- INCLUDE Unsigned

private theorem less (x y : BitVec 8) :
    evalBinOp .lt (byte x) (byte y) = .ok (.bool (decide (x.toNat < y.toNat))) := by
  have hd (z : BitVec 8) :
      decodeScalar ⟨.i8, false, BitVec.ofNat 128 z.toNat⟩ = Int.ofNat z.toNat := by
    rw [decodeScalar_unsigned_of_lt (by rw [widen]; exact z.isLt), widen]
  have hc := (evalBinOp_cmp_eq .i8 false
    (BitVec.ofNat 128 x.toNat) (BitVec.ofNat 128 y.toNat)).2.2.1
  rw [hd x, hd y] at hc
  by_cases h : x.toNat < y.toNat
  · have hi : Int.ofNat x.toNat < Int.ofNat y.toNat := Int.ofNat_lt.mpr h
    rw [decide_eq_true hi] at hc
    rw [decide_eq_true h]
    exact hc
  · have hi : ¬ Int.ofNat x.toNat < Int.ofNat y.toNat := fun ht => h (Int.ofNat_lt.mp ht)
    rw [decide_eq_false hi] at hc
    rw [decide_eq_false h]
    exact hc

-- INCLUDE Assign

-- Both branches execute thirteen transitions, including the return.
private theorem run (x y : BitVec 8) :
    ∃ out, wpProg entry 13 (inputs x y) (fun o => o = out) ∧ maximum x y out := by
  let val (a : BitVec 8) : LocalSlot := .immediate (some (byte a))
  let empty : LocalSlot := .immediate none
  let slots (result cond left right : LocalSlot) :=
    [result, val x, val y, cond, left, right]
  let frame (b i : Nat) (result cond left right : LocalSlot) :=
    mkState b i (slots result cond left right)
  have init : initState entry (inputs x y) = .ok (frame 0 0 empty .dead .dead .dead) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x, byte y] [.int .i8 false, .int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have first : evalStep entry 0 (frame 0 2 empty empty empty .dead) =
      .step (frame 0 3 empty empty (val x) .dead) :=
    assign (mid := slots empty empty empty .dead) 4 (.int .i8 false)
      (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
  have second : evalStep entry 0 (frame 0 4 empty empty (val x) empty) =
      .step (frame 0 5 empty empty (val x) (val y)) :=
    assign (mid := slots empty empty (val x) empty) 5 (.int .i8 false)
      (.use (.copy ⟨2, []⟩)) (byte y) rfl rfl rfl rfl (valid y) rfl rfl
  let flag (v : Bool) : LocalSlot := .immediate (some (.bool v))
  have compare : evalStep entry 0 (frame 0 5 empty empty (val x) (val y)) =
      .step (frame 0 6 empty (flag (decide (x.toNat < y.toNat))) empty empty) := by
    refine assign (mid := slots empty empty empty empty) 3 .bool
      (.binaryOp .lt (.move ⟨4, []⟩) (.move ⟨5, []⟩))
      (.bool (decide (x.toNat < y.toNat))) rfl rfl rfl ?_ rfl rfl rfl
    change (match evalBinOp .lt (byte x) (byte y) with
      | .error k => Except.error k
      | .ok v => Except.ok (v, slots empty empty empty empty, entryMemory)) = _
    rw [less]
  let z := if x.toNat < y.toNat then y else x
  refine ⟨.returned ⟨byte z, ⟨[]⟩⟩, ?_, ?_⟩
  · apply wpProg_of_execProg
    unfold execProg
    rw [init]
    apply stepV1_exec_step (s' := frame 0 1 empty empty .dead .dead) rfl
    apply stepV1_exec_step (s' := frame 0 2 empty empty empty .dead) rfl
    apply stepV1_exec_step first
    apply stepV1_exec_step (s' := frame 0 4 empty empty (val x) empty) rfl
    apply stepV1_exec_step second
    apply stepV1_exec_step compare
    by_cases h : x.toNat < y.toNat
    · rw [decide_eq_true h]
      have result : evalStep entry 0 (frame 1 2 empty empty .dead .dead) =
          .step (frame 1 3 (val y) empty .dead .dead) :=
        assign (mid := slots empty empty .dead .dead) 0 (.int .i8 false)
          (.use (.copy ⟨2, []⟩)) (byte y) rfl rfl rfl rfl (valid y) rfl rfl
      apply stepV1_exec_step (s' := frame 1 0 empty empty empty empty) rfl
      apply stepV1_exec_step (s' := frame 1 1 empty empty empty .dead) rfl
      apply stepV1_exec_step (s' := frame 1 2 empty empty .dead .dead) rfl
      apply stepV1_exec_step result
      rw [show z = y from ite_eq_left h]
      rfl
    · rw [decide_eq_false h]
      have result : evalStep entry 0 (frame 2 2 empty empty .dead .dead) =
          .step (frame 2 3 (val x) empty .dead .dead) :=
        assign (mid := slots empty empty .dead .dead) 0 (.int .i8 false)
          (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
      apply stepV1_exec_step (s' := frame 2 0 empty empty empty empty) rfl
      apply stepV1_exec_step (s' := frame 2 1 empty empty empty .dead) rfl
      apply stepV1_exec_step (s' := frame 2 2 empty empty .dead .dead) rfl
      apply stepV1_exec_step result
      rw [show z = x from ite_eq_right h]
      rfl
  · refine ⟨z, rfl, ?_⟩
    by_cases h : x.toNat < y.toNat
    · rw [show z = y from ite_eq_left h]
      exact ⟨Or.inr rfl, Nat.le_of_lt h, Nat.le_refl _⟩
    · rw [show z = x from ite_eq_right h]
      exact ⟨Or.inl rfl, Nat.le_refl _, Nat.le_of_not_gt h⟩

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro args h _
      change checkArgsMatch args [.int .i8 false, .int .i8 false] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨b, last, hb, vb, nil⟩ := checkArgsMatch_cons_iff.mp tail
      let ⟨x, hx⟩ := canonical va
      let ⟨y, hy⟩ := canonical vb
      rw [ha, hb, checkArgsMatch_nil_iff.mp nil, hx, hy]
      let ⟨_, hw, _⟩ := run x y
      exact (spec_and_behavior_of_wp_eq hw).1
    | succ id => cases found
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x y
    let ⟨out, hw, hp⟩ := run x y
    have facts := spec_and_behavior_of_wp_eq hw
    exact ⟨facts.2.2.2 _ hp, facts.2.2.1, out, facts.2.1, hp⟩
end Proof
