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

private theorem calculate (x : BitVec 8) :
    evalBinOp .div (byte x) (.scalar ⟨.i8, false, BitVec.ofNat 128 2⟩) =
      .ok (byte (BitVec.ofNat 8 (x.toNat / 2))) := by
  have hx : (BitVec.ofNat 128 x.toNat).toNat < intWidthModulus .i8 := by
    rw [widen]
    exact x.isLt
  have ht : (BitVec.ofNat 128 2).toNat < intWidthModulus .i8 := by decide
  dsimp only [byte, evalBinOp]
  rw [ite_bool_false (b := BinOp.div.isShift) rfl,
      ite_bool_false (b := !(IntWidth.beq .i8 .i8 && (false == false))) rfl,
      decodeScalar_unsigned_of_lt hx, decodeScalar_unsigned_of_lt ht,
      widen, show (BitVec.ofNat 128 2).toNat = 2 from rfl]
  dsimp only [evalArithOp]
  rw [ite_bool_false (b := (true && (Int.ofNat 2 == 0))) rfl,
      ite_bool_false (b := (false && true && _)) rfl,
      show intTdiv (.ofNat x.toNat) (.ofNat 2) = .ofNat (x.toNat / 2) from rfl,
      truncateScalar_unsigned_eq]
  dsimp only
  rw [ite_bool_false (b := (_ && BinOp.div.isUnchecked)) (Bool.and_false _),
      ite_bool_false (b := BinOp.div.isOverflowing) rfl]
  apply congrArg Except.ok
  apply congrArg (fun bv => Val.scalar ⟨.i8, false, bv⟩)
  apply bitVec_eq_of_toNat_eq
  rw [truncateBits_bvOfInt_ofNat_toNat, widen]
  rfl

-- The zero-divisor assertion is a real MIR branch. Require it to take
-- the successful edge, then prove that division returns for every byte.
private theorem run (x : BitVec 8) :
    wpProg entry 7 (input x) (fun out => out = result x) := by
  let val : LocalSlot := .immediate (some (byte x))
  let empty : LocalSlot := .immediate none
  let flag : LocalSlot := .immediate (some (.bool false))
  let y := BitVec.ofNat 8 (x.toNat / 2)
  let ret : LocalSlot := .immediate (some (byte y))
  have init : initState entry (input x) = .ok (mkState 0 0 [empty, val, .dead, empty]) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  have copy : evalStep entry 0 (mkState 0 1 [empty, val, empty, empty]) =
      .step (mkState 0 2 [empty, val, val, empty]) :=
    assign (mid := [empty, val, empty, empty]) 2 (.int .i8 false)
      (.use (.copy ⟨1, []⟩)) (byte x) rfl rfl rfl rfl (valid x) rfl rfl
  have compute : evalStep entry 0 (mkState 1 0 [empty, val, val, empty]) =
      .step (mkState 1 1 [ret, val, empty, empty]) := by
    refine assign (mid := [empty, val, empty, empty]) 0 (.int .i8 false)
      (.binaryOp .div (.move ⟨2, []⟩) (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 2)⟩))
      (byte y) rfl rfl rfl ?_ (valid y) rfl rfl
    change (match evalBinOp .div (byte x) (.scalar ⟨.i8, false, BitVec.ofNat 128 2⟩) with
      | .error k => Except.error k
      | .ok v => Except.ok (v, [empty, val, empty, empty], entryMemory)) = _
    rw [calculate]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := mkState 0 1 [empty, val, empty, empty]) rfl
  apply stepV1_exec_step copy
  apply stepV1_exec_step (s' := mkState 0 3 [empty, val, val, flag]) rfl
  apply stepV1_exec_step (s' := mkState 1 0 [empty, val, val, empty]) rfl
  apply stepV1_exec_step compute
  apply stepV1_exec_step (s' := mkState 1 2 [ret, val, .dead, empty]) rfl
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
      change checkArgsMatch args [.int .i8 false] = true at h
      let ⟨a, rest, ha, va, tail⟩ := checkArgsMatch_cons_iff.mp h
      let ⟨x, hx⟩ := canonical va
      rw [ha, checkArgsMatch_nil_iff.mp tail, hx]
      exact (spec_and_behavior_of_wp_eq (run x)).1
    | succ id => cases found
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x
    have h := spec_and_behavior_of_wp_eq (run x)
    refine ⟨h.2.1, h.2.2.1, ?_⟩
    intro guard
    have even : x.toNat % 2 = 0 := guard
    apply h.2.2.2
    refine ⟨BitVec.ofNat 8 (x.toNat / 2), rfl, ?_⟩
    have bound : x.toNat / 2 < 2 ^ 8 := Nat.lt_of_le_of_lt (Nat.div_le_self _ _) x.isLt
    have eq := Nat.mod_add_div x.toNat 2
    rw [even, Nat.zero_add, Nat.two_mul] at eq
    rw [show (BitVec.ofNat 8 (x.toNat / 2)).toNat = x.toNat / 2 from Nat.mod_eq_of_lt bound]
    exact eq
end Proof
