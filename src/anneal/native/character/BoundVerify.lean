private abbrev sourceTy : MirTy := .char
private abbrev resultTy : MirTy := .bool
private def operation : Rvalue :=
  .binaryOp .le (.move ⟨2, []⟩) (.constant ⟨.char, .scalar (BitVec.ofNat 128 0x10ffff)⟩)

private theorem valid (x : Char) : checkVal (argument x) sourceTy = true := rfl

private theorem canonical {v : Val} (h : checkVal v sourceTy = true) :
    ∃ c : Char, v = argument c := by
  rw [checkVal_iff_ty?] at h
  cases v with
  | char c => exact ⟨c, rfl⟩
  | tuple _ =>
    let ⟨_, impossible⟩ := Val.ty?_tuple_some h
    cases impossible
  | scalar _ | enumVal _ _ =>
    dsimp only [Val.ty?] at h
    split at h <;> cases h
  | _ => cases h

private theorem fulfills (x : Source) : post x (result x) := rfl

private theorem calculate (x : Source) :
    let v := LocalSlot.immediate (some (argument x))
    let e := LocalSlot.immediate none
    evalRvalue Captured.body_0.locals [e, v, v] entryMemory resultTy operation =
      .ok (output x, [e, v, e], entryMemory) := by
  have upper : x.toNat < 0x110000 := by
    cases x.valid with
    | inl low => exact Nat.lt_trans low (by decide)
    | inr high => exact high.2
  have le : Int.ofNat x.toNat ≤ Int.ofNat 0x10ffff :=
    Int.ofNat_le.mpr (Nat.le_of_lt_succ upper)
  have compare : evalBinOp .le (.char x) (.char (Char.ofNat 0x10ffff)) = .ok (.bool true) := by
    change Except.ok (Val.bool (decide (Int.ofNat x.toNat ≤ Int.ofNat 0x10ffff))) = _
    rw [decide_eq_true le]
  intro v e
  change (match evalBinOp .le (.char x) (.char (Char.ofNat 0x10ffff)) with
    | .error k => Except.error k
    | .ok y => Except.ok (y, [e, v, e], entryMemory)) = _
  rw [compare]
  rfl
