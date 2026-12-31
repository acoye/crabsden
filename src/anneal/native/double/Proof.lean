module
prelude
public import Expected
import Anneal.MirWp.V2StepShield
import Init.Data.BitVec.Bootstrap
import Init.Data.Int.Order
import Init.Omega

namespace Proof
open Trusted.MirAst Trusted.MirSemantics Anneal.MirWp Spec

private noncomputable def p := entryProgForBody Captured.program 0
private def put (v : Val) := LocalSlot.immediate (some v)
private def u := put .unit
private def e := LocalSlot.immediate none
private def d := LocalSlot.dead
private def pair (x : Nat) := Val.tuple [byte x, word 0]
private noncomputable def st (cm : CallerMemory) (b i : Nat) (ls : List LocalSlot) :=
  stateV2 (frameV2 0 b i ls) cm (entryMemoryWithCaller cm)

private theorem ok8 {n : Nat} (h : n < 256) : checkValV2 (byte n) (.int .i8 false) = true :=
  checkValV2_int_iff.mpr ⟨_, rfl, truncateBits_ofNat_of_lt .i8 h⟩
private theorem ok16 {n : Nat} (h : n < 65536) : checkValV2 (word n) (.int .i16 false) = true :=
  checkValV2_int_iff.mpr ⟨_, rfl, truncateBits_ofNat_of_lt .i16 h⟩

private def startup (x : Nat) (a b c f g : LocalSlot) :=
  [e, put (byte x), a, b, c, f, g, u, d, d, e, d, e]

private def header (x n s : Nat) :=
  startup x (put (byte n)) (put (word s)) d d u

private theorem start (x : Nat) (cm : CallerMemory) (hx : x < 256) {post : TerminalOut → Prop}
    (next : RunsV2 p post (st cm 1 0 (header x x 0))) :
    RunsV2 p post (st cm 0 0 (startup x d d d d d)) := by
  let a := put (byte x)
  let b := put (word 0)
  let t := put (pair x)
  let f := startup x
  have ha := ok8 hx
  have hl : checkValV2List [byte x, word 0] [.int .i8 false, .int .i16 false] = true :=
    checkValV2List_cons_iff.mpr ⟨_, _, rfl, ha, rfl⟩
  have ht : checkValV2 (pair x) Captured.ty_0 = true :=
    checkValV2_struct_iff.mpr ⟨_, rfl, hl⟩
  have agg : evalStepV2 p (st cm 0 3 (f d d e a d)) =
      .step (st cm 0 4 (f d d t e d)) := by
    refine evalStepV2_assign_local (body := Captured.body_0) (l1 := f d d e e d)
      (v := pair x) (m1 := entryMemoryWithCaller cm) rfl rfl rfl rfl ?_
      (writePlaceDestV2_immediate_ok ht rfl rfl)
    change (if !checkValV2List [byte x, word 0] [.int .i8 false, .int .i16 false]
      then Except.error FaultKind.unsupported else _) = _
    rw [hl]
    rfl
  have load : evalStepV2 p (st cm 0 7 (f e d t d d)) =
      .step (st cm 0 8 (f a d t d d)) :=
    evalStepV2_assign_local (body := Captured.body_0) (l1 := f e d t d d)
      rfl rfl rfl rfl rfl (writePlaceDestV2_immediate_ok ha rfl rfl)
  have copy : evalStepV2 p (st cm 0 2 (f d d e e d)) =
      .step (st cm 0 3 (f d d e a d)) :=
    evalStepV2_assign_local (body := Captured.body_0) (l1 := f d d e e d)
      rfl rfl rfl rfl rfl (writePlaceDestV2_immediate_ok ha rfl rfl)
  apply runsV2_step (s' := st cm 0 1 (f d d e d d)) rfl
  apply runsV2_step (s' := st cm 0 2 (f d d e e d)) rfl
  apply runsV2_step copy
  apply runsV2_step agg
  apply runsV2_step (s' := st cm 0 5 (f d d t d d)) rfl
  apply runsV2_step (s' := st cm 0 6 (f d d t d d)) rfl
  apply runsV2_step (s' := st cm 0 7 (f e d t d d)) rfl
  apply runsV2_step load
  apply runsV2_step (s' := st cm 0 9 (f a e t d d)) rfl
  apply runsV2_step (s' := st cm 0 10 (f a b t d d)) rfl
  apply runsV2_step (s' := st cm 0 11 (f a b d d d)) rfl
  apply runsV2_step (s' := st cm 0 12 (f a b d d u)) rfl
  exact runsV2_step (s' := st cm 1 0 (header x x 0)) rfl next
private theorem wide {n : Nat} (h : n < 65536) :
    (BitVec.ofNat 128 n).toNat = n := by
  apply Nat.mod_eq_of_lt
  exact Nat.lt_of_lt_of_le h (by decide)

private theorem positive {n : Nat} (h : n + 1 < 256) :
    evalBinOp .gt (byte (n+1)) (byte 0) = .ok (.bool true) := by
  have cmp := (evalBinOp_cmp_eq .i8 false
    (BitVec.ofNat 128 (n+1)) (BitVec.ofNat 128 0)).2.2.2.2.1
  have hx := wide (n := n+1) (by omega)
  have he : (BitVec.ofNat 128 (n+1)).toNat < intWidthModulus .i8 := by rw [hx]; exact h
  have hp : Int.ofNat (n+1) > Int.ofNat 0 := Int.ofNat_lt.mpr (Nat.zero_lt_succ n)
  rw [decodeScalar_unsigned_of_lt he, hx,
    show decodeScalar ⟨.i8, false, BitVec.ofNat 128 0⟩ = Int.ofNat 0 from rfl,
    decide_eq_true hp] at cmp
  exact cmp

private theorem dec {n : Nat} (h : n + 1 < 256) :
    evalBinOp .sub (byte (n+1)) (byte 1) = .ok (byte n) := by
  have hx := wide (n := n+1) (by omega)
  have he : (BitVec.ofNat 128 (n+1)).toNat < intWidthModulus .i8 := by rw [hx]; exact h
  have hc := evalBinOp_sub_unsigned_eq .i8 (b₂ := BitVec.ofNat 128 1) he (by decide)
  rw [hx] at hc
  have hm : Nat.mod (n + 1 + (intWidthModulus .i8 - (BitVec.ofNat 128 1).toNat))
      (intWidthModulus .i8) = n := by
    change (n + 256) % 256 = n
    omega
  rw [hm] at hc
  exact hc

private theorem inc {s : Nat} (h : s + 2 < 65536) :
    evalBinOp .add (word s) (word 2) = .ok (word (s+2)) := by
  have hx := wide (n := s) (by omega)
  have he : (BitVec.ofNat 128 s).toNat < intWidthModulus .i16 := by
    rw [hx]
    change s < 65536
    omega
  have hc := evalBinOp_add_unsigned_eq .i16 (b₂ := BitVec.ofNat 128 2) he (by decide)
  rw [hx] at hc
  have hm : Nat.mod (s + (BitVec.ofNat 128 2).toNat) (intWidthModulus .i16) = s + 2 :=
    Nat.mod_eq_of_lt h
  rw [hm] at hc
  exact hc

-- The loop preserves sum + 2 * left. The original byte (slot 1) never changes.
private def ls (x n s : Nat) (c tmp : LocalSlot) :=
  [e, put (byte x), put (byte n), put (word s), d, d, u, u, c, tmp, e, d, e]

private theorem iterate (x : Nat) (cm : CallerMemory) (hcm : validCallerMemory cm = true)
    (n s : Nat) (hx : x < 256) (inv : s + 2*n = 2*x) :
    RunsV2 p (fun out => out = .returned ⟨word (2*x), cm⟩) (st cm 1 0 (header x n s)) := by
  induction n generalizing s with
  | zero =>
    have hs : s = 2*x := by omega
    subst s
    let l := ls x 0 (2*x)
    let exit (r a b g k : LocalSlot) := [r, put (byte x), a, b, d, d, g, u, e, d, e, k, e]
    let a := put (byte 0)
    let b := put (word (2*x))
    let out (r a b g : LocalSlot) := [r, put (byte x), a, b, d, d, g, u, d, d, e, d, e]
    have ret : evalStepV2 p (st cm 3 6 (out e a b d)) =
        .step (st cm 3 7 (out b a b d)) :=
      evalStepV2_assign_local (body := Captured.body_0) (l1 := out e a b d)
        rfl rfl rfl rfl rfl (writePlaceDestV2_immediate_ok (ok16 (n := 2*x) (by omega)) rfl rfl)
    apply runsV2_step (s' := st cm 1 1 (l e d)) rfl
    apply runsV2_step (s' := st cm 1 2 (l e e)) rfl
    apply runsV2_step (s' := st cm 1 3 (l e a)) rfl
    apply runsV2_step (s' := st cm 1 4 (l (put (.bool false)) e)) rfl
    apply runsV2_step (s' := st cm 3 0 (l e e)) rfl
    apply runsV2_step (s' := st cm 3 1 (exit e a b u d)) rfl
    apply runsV2_step (s' := st cm 3 2 (exit e a b u u)) rfl
    apply runsV2_step (s' := st cm 3 3 (exit e a b u u)) rfl
    apply runsV2_step (s' := st cm 3 4 (exit e a b u d)) rfl
    apply runsV2_step (s' := st cm 3 5 (out e a b u)) rfl
    apply runsV2_step (s' := st cm 3 6 (out e a b d)) rfl
    apply runsV2_step ret
    apply runsV2_step (s' := st cm 3 8 (out b a d d)) rfl
    apply runsV2_step (s' := st cm 3 9 (out b d d d)) rfl
    exact runsV2_done (evalStepV2_return_entry_ok (body := Captured.body_0)
      hcm rfl rfl rfl rfl rfl rfl rfl rfl rfl rfl rfl) rfl
  | succ n ih =>
    have hn : n + 1 < 256 := by omega
    have hs : s + 2 < 65536 := by omega
    let l := ls x (n+1) s
    let a := put (byte (n+1))
    let m := entryMemoryWithCaller cm
    have read : evalStepV2 p (st cm 1 2 (l e e)) = .step (st cm 1 3 (l e a)) :=
      evalStepV2_assign_local (body := Captured.body_0) (l1 := l e e)
        rfl rfl rfl rfl rfl (writePlaceDestV2_immediate_ok (ok8 hn) rfl rfl)
    have test : evalStepV2 p (st cm 1 3 (l e a)) =
        .step (st cm 1 4 (l (put (.bool true)) e)) := by
      refine evalStepV2_assign_local (body := Captured.body_0) (l1 := l e e)
        (v := .bool true) (m1 := m) rfl rfl rfl rfl ?_ rfl
      change (match evalBinOp .gt (byte (n+1)) (byte 0) with
        | .error k => Except.error k
        | .ok v => Except.ok (v, l e e, m)) = _
      rw [positive hn]
    have sub : evalStepV2 p (st cm 2 1 (l e d)) =
        .step (st cm 2 2 (ls x n s e d)) := by
      refine evalStepV2_assign_local (body := Captured.body_0) (l1 := l e d)
        (v := byte n) (m1 := m) rfl rfl rfl rfl ?_
        (writePlaceDestV2_immediate_ok (ok8 (by omega)) rfl rfl)
      change (match evalBinOp .sub (byte (n+1)) (byte 1) with
        | .error k => Except.error k
        | .ok v => Except.ok (v, l e d, m)) = _
      rw [dec hn]
    have add : evalStepV2 p (st cm 2 2 (ls x n s e d)) =
        .step (st cm 2 3 (ls x n (s+2) e d)) := by
      refine evalStepV2_assign_local (body := Captured.body_0) (l1 := ls x n s e d)
        (v := word (s+2)) (m1 := m) rfl rfl rfl rfl ?_
        (writePlaceDestV2_immediate_ok (ok16 hs) rfl rfl)
      change (match evalBinOp .add (word s) (word 2) with
        | .error k => Except.error k
        | .ok v => Except.ok (v, ls x n s e d, m)) = _
      rw [inc hs]
    apply runsV2_step (s' := st cm 1 1 (l e d)) rfl
    apply runsV2_step (s' := st cm 1 2 (l e e)) rfl
    apply runsV2_step read
    apply runsV2_step test
    apply runsV2_step (s' := st cm 2 0 (l e e)) rfl
    apply runsV2_step (s' := st cm 2 1 (l e d)) rfl
    apply runsV2_step sub
    apply runsV2_step add
    apply runsV2_step (s' := st cm 2 4 (ls x n (s+2) e d)) rfl
    apply runsV2_step (s' := st cm 2 5 (header x n (s+2))) rfl
    apply runsV2_step (s' := st cm 1 0 (header x n (s+2))) rfl
    exact ih (s+2) (by omega)

private theorem total (x : BitVec 8) (cm : CallerMemory) (hcm : validCallerMemory cm = true) :
    ∃ fuel, execProgV2 p fuel (input x cm)
      (fun out => out = .returned ⟨word (2*x.toNat), cm⟩) := by
  have hx : x.toNat < 256 := x.isLt
  have hq : ValidEntryArgsV2 Captured.body_0 (input x cm) := by
    refine ⟨hcm, ?_, rfl, rfl, rfl⟩
    exact checkArgsMatchV2_cons_iff.mpr ⟨_, _, rfl, ok8 hx, rfl⟩
  have hinit := initStateV2_ok_of_admitted (p := p) (body := Captured.body_0)
    rfl rfl hq
  apply execProgV2_of_runsV2 hinit
  exact start x.toNat cm hx (iterate x.toNat cm hcm x.toNat 0 hx (by omega))

private theorem canonical {v : Val} (h : checkValV2 v (.int .i8 false) = true) :
    ∃ x : BitVec 8, v = byte x.toNat := by
  let ⟨bits, hv, ht⟩ := checkValV2_int_iff.mp h
  have he : bits.toNat % 256 = bits.toNat :=
    (toNat_truncateBits .i8 bits).symm.trans (congrArg BitVec.toNat ht)
  let x := BitVec.ofNat 8 bits.toNat
  have hx : x.toNat = bits.toNat := he
  have hb : BitVec.ofNat 128 x.toNat = bits := by
    apply bitVec_eq_of_toNat_eq
    rw [wide (by have hw := x.isLt; omega), hx]
  exact ⟨x, by rw [hv, byte, hb]⟩

public theorem verify : Expected.claim := by
  refine ⟨rfl, rfl, rfl, rfl, rfl, rfl, ?_, ?_⟩
  · intro id body found
    cases id with
    | zero =>
      have same : Captured.body_0 = body := Option.some.inj found
      subst body
      refine ⟨rfl, rfl, ?_⟩
      intro q hv _
      cases q with
      | mk args cm =>
        have ha : checkArgsMatchV2 args [.int .i8 false] = true := hv.2.1
        let ⟨a, rest, ha, va, tail⟩ := checkArgsMatchV2_cons_iff.mp ha
        let ⟨x, hx⟩ := canonical va
        rw [ha, checkArgsMatchV2_nil_iff.mp tail, hx]
        let ⟨_, hw⟩ := total x cm hv.1
        exact (spec_and_behaviorV2_of_exec_eq hw).1
    | succ id => cases found
  · refine ⟨⟨Captured.body_0, rfl, rfl, rfl, rfl⟩, ?_⟩
    intro x cm hcm
    let ⟨_, hw⟩ := total x cm hcm
    have facts := spec_and_behaviorV2_of_exec_eq hw
    exact ⟨facts.2.2.2 _ rfl, facts.2.2.1, facts.2.1⟩
end Proof
