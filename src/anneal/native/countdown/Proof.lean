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

private def val (n : Nat) : Val := .scalar ⟨.i8, false, BitVec.ofNat 128 n⟩

private theorem wide {n : Nat} (h : n < 256) : (BitVec.ofNat 128 n).toNat = n :=
  Nat.mod_eq_of_lt (Nat.lt_of_lt_of_le h (by decide))

private theorem fits {n : Nat} (h : n < 256) :
    (BitVec.ofNat 128 n).toNat < intWidthModulus .i8 := by
  rw [wide h]
  exact h

private theorem positive {n : Nat} (h : n + 1 < 256) :
    evalBinOp .gt (val (n+1)) (val 0) = .ok (.bool true) := by
  have cmp := (evalBinOp_cmp_eq .i8 false
    (BitVec.ofNat 128 (n+1)) (BitVec.ofNat 128 0)).2.2.2.2.1
  have hp : Int.ofNat (n+1) > Int.ofNat 0 := Int.ofNat_lt.mpr (Nat.zero_lt_succ n)
  rw [decodeScalar_unsigned_of_lt (fits h), wide h,
    show decodeScalar ⟨.i8, false, BitVec.ofNat 128 0⟩ = Int.ofNat 0 from rfl,
    decide_eq_true hp] at cmp
  exact cmp

private theorem dec {n : Nat} (h : n + 1 < 256) :
    evalBinOp .sub (val (n+1)) (val 1) = .ok (val n) := by
  have hc := evalBinOp_sub_unsigned_eq .i8 (b₂ := BitVec.ofNat 128 1) (fits h) (by decide)
  rw [wide h] at hc
  have hm : Nat.mod (n + 1 + (intWidthModulus .i8 - (BitVec.ofNat 128 1).toNat))
      (intWidthModulus .i8) = n := by
    change (n + 256) % 256 = n
    rw [Nat.add_mod_right, Nat.mod_eq_of_lt (Nat.lt_of_succ_lt h)]
  rw [hm] at hc
  exact hc

private def put (v : Val) := LocalSlot.immediate (some v)
private def u := put .unit
private def e := LocalSlot.immediate none
private def d := LocalSlot.dead
private def slots (n : Nat) (c t : LocalSlot) := [e, put (val n), u, u, c, t, e, d, e]
private noncomputable def head (n : Nat) := mkState 1 0 (slots n d d)

-- A nonzero iteration takes ten steps. The test, exit and return take thirteen.
private def budget : Nat → Nat
  | 0 => 13
  | n+1 => budget n + 10

private theorem iterate (n : Nat) (hn : n < 256) :
    execState entry (budget n) (head n) (fun out => out = result 0) := by
  induction n with
  | zero =>
    change execState entry 13 (head 0) (fun out => out = result 0)
    rfl
  | succ n ih =>
    let l := slots (n+1)
    let a := put (val (n+1))
    have read : evalStep entry 0 (mkState 1 2 (l e e)) = .step (mkState 1 3 (l e a)) :=
      assign (mid := l e e) 5 (.int .i8 false) (.use (.copy ⟨1, []⟩)) (val (n+1))
        rfl rfl rfl rfl (checkVal_scalar_of_toNat_lt (fits hn)) rfl rfl
    have test : evalStep entry 0 (mkState 1 3 (l e a)) =
        .step (mkState 1 4 (l (put (.bool true)) e)) := by
      refine assign (mid := l e e) 4 .bool
        (.binaryOp .gt (.move ⟨5, []⟩) (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 0)⟩))
        (.bool true) rfl rfl rfl ?_ rfl rfl rfl
      change (match evalBinOp .gt (val (n+1)) (val 0) with
        | .error k => Except.error k
        | .ok v => Except.ok (v, l e e, entryMemory)) = _
      rw [positive hn]
    have sub : evalStep entry 0 (mkState 2 1 (l e d)) =
        .step (mkState 2 2 (slots n e d)) := by
      let rhs := Rvalue.binaryOp .sub (.copy ⟨1, []⟩) (.constant ⟨.int .i8 false, .scalar (BitVec.ofNat 128 1)⟩)
      have ev : evalRvalue Captured.body_0.locals (l e d) entryMemory (.int .i8 false) rhs =
          .ok (val n, l e d, entryMemory) := by
        change (match evalBinOp .sub (val (n+1)) (val 1) with
          | .error k => Except.error k
          | .ok v => Except.ok (v, l e d, entryMemory)) = _
        rw [dec hn]
      have hv : checkVal (val n) (.int .i8 false) = true :=
        checkVal_scalar_of_toNat_lt (fits (Nat.lt_of_succ_lt hn))
      unfold evalStep
      dsimp only [mkState, activeFrameBody, entry, entryProgForBody, Captured.program,
        Captured.body_0, Trusted.MirSemantics.getElem?, attachCallers, evalStatement]
      dsimp only [Captured.body_0, rhs] at ev
      rw [ev]
      dsimp only [writePlace]
      rw [hv]
      rfl
    change execState entry (budget n + 10) (head (n+1)) _
    apply stepV1_exec_step (s' := mkState 1 1 (l e d)) rfl
    apply stepV1_exec_step (s' := mkState 1 2 (l e e)) rfl
    apply stepV1_exec_step read
    apply stepV1_exec_step test
    apply stepV1_exec_step (s' := mkState 2 0 (l e e)) rfl
    apply stepV1_exec_step (s' := mkState 2 1 (l e d)) rfl
    apply stepV1_exec_step sub
    apply stepV1_exec_step (s' := mkState 2 3 (slots n e d)) rfl
    apply stepV1_exec_step (s' := mkState 2 4 (slots n d d)) rfl
    apply stepV1_exec_step (s' := head n) rfl
    exact ih (Nat.lt_of_succ_lt hn)

private theorem run (x : BitVec 8) :
    wpProg entry (budget x.toNat + 2) (input x) (fun out => out = result x) := by
  let initial := [e, put (byte x), d, u, d, d, e, d, e]
  have init : initState entry (input x) = .ok (mkState 0 0 initial) := by
    apply initState_eq_ok (body := Captured.body_0) rfl rfl
    change checkArgsMatch [byte x] [.int .i8 false] = true
    simp only [checkArgsMatch, valid, Bool.true_and]
  apply wpProg_of_execProg
  unfold execProg
  rw [init]
  apply stepV1_exec_step (s' := mkState 0 1 (slots x.toNat d d)) rfl
  apply stepV1_exec_step (s' := head x.toNat) rfl
  exact iterate x.toNat x.isLt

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
    exact ⟨h.2.2.2 _ rfl, h.2.2.1, h.2.1⟩
end Proof
