module
prelude
public import Expected
import Anneal.MirWp.Execution
import Init.Data.BitVec.Bootstrap
import Init.Data.Int.Order

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

-- INCLUDE Unsigned

-- INCLUDE Assign

private def wrapped (x : BitVec 8) : TerminalOut :=
  .returned ⟨byte (BitVec.ofNat 8 (exactValue x.toNat)), (input x).callerMem⟩

private theorem calculate (x : BitVec 8) :
    evalBinOp .__OP__ (byte x) (.scalar ⟨.i8, false, BitVec.ofNat 128 operand⟩) =
      .ok (byte (BitVec.ofNat 8 (exactValue x.toNat))) := by
  have hc := evalBinOp___OP___unsigned_eq .i8
    (b₁ := BitVec.ofNat 128 x.toNat) (b₂ := BitVec.ofNat 128 operand)
    (by rw [widen]; exact x.isLt) (by decide)
  rw [widen, show (BitVec.ofNat 128 operand).toNat = operand from by decide] at hc
  exact hc

-- MIR v1 disables overflow checks. Establish defined behavior on every byte.
private theorem run (x : BitVec 8) :
    wpProg entry 5 (input x) (fun out => out = wrapped x) := by
  let val : LocalSlot := .immediate (some (byte x))
  let empty : LocalSlot := .immediate none
  let y := BitVec.ofNat 8 (exactValue x.toNat)
  let ret : LocalSlot := .immediate (some (byte y))
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val, .dead]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have copy : evalStep entry 0 (mkState 0 1 [empty, val, empty]) =
      .step (mkState 0 2 [empty, val, val]) :=
    assign (mid := [empty, val, empty]) 2 (.int .i8 false)
      (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
  have compute : evalStep entry 0 (mkState 0 2 [empty, val, val]) =
      .step (mkState 0 3 [ret, val, empty]) := by
    refine assign (mid := [empty, val, empty]) 0 (.int .i8 false)
      (.binaryOp .__OP__ (.move ⟨2, []⟩) (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 operand)⟩))
      (byte y) rfl rfl rfl ?_ (valid y) rfl rfl
    change (match evalBinOp .__OP__ (byte x) (.scalar ⟨.i8, false, BitVec.ofNat 128 operand⟩) with
      | .error k => Except.error k
      | .ok v => Except.ok (v, [empty, val, empty], entryMemory)) = _
    rw [calculate]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := mkState 0 1 [empty, val, empty]) rfl
  apply stepV1_exec_step copy
  apply stepV1_exec_step compute
  apply stepV1_exec_step (s' := mkState 0 4 [ret, val, .dead]) rfl
  rfl

-- The interval is nonempty. Check monotonicity and the endpoint in Lean.
private theorem fits (x : BitVec 8) (h : allowed x) : exactValue x.toNat < 256 := by
  have hx : x.toNat ≤ upper - 1 := Nat.le_sub_one_of_lt h.2
  exact Nat.lt_of_le_of_lt (Nat.__OP___le___OP__ hx (Nat.le_refl operand))
    (show exactValue (upper - 1) < 256 from by decide)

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
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, by decide, by decide, ?_⟩
    intro x allowed
    have bound := fits x allowed
    have eq : wrapped x = result x := by
      unfold wrapped result byte
      rw [show (BitVec.ofNat 8 (exactValue x.toNat)).toNat = exactValue x.toNat
        from Nat.mod_eq_of_lt bound]
    have h := spec_and_behavior_of_wp_eq (run x)
    rw [eq] at h
    exact ⟨bound, h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩
end Proof
