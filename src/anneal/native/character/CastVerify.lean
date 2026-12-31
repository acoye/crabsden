-- INCLUDE Unsigned

private abbrev sourceTy : MirTy := .int .i8 false
private abbrev resultTy : MirTy := .char
private def operation : Rvalue := .cast .intToInt (.move ⟨2, []⟩) .char

private theorem fulfills (x : Source) : post x (result x) := by
  have legal : x.toNat.isValidChar := Or.inl (Nat.lt_of_lt_of_le x.isLt (by decide))
  refine ⟨Char.ofNat x.toNat, rfl, ?_⟩
  rw [Char.ofNat, dite_eq_left legal]
  rfl

private theorem calculate (x : Source) :
    let v := LocalSlot.immediate (some (argument x))
    let e := LocalSlot.immediate none
    evalRvalue Captured.body_0.locals [e, v, v] entryMemory resultTy operation =
      .ok (output x, [e, v, e], entryMemory) := by
  have bits : intLikeBits (byte x) = some x.toNat := by
    change some (truncateBits .i8 (BitVec.ofNat 128 x.toNat)).toNat = _
    rw [toNat_truncateBits, widen]
    exact congrArg some (Nat.mod_eq_of_lt x.isLt)
  have cast : evalIntToIntCast (byte x) .char = .ok (output x) := by
    rw [evalIntToIntCast, bits]
    change (if Nat.ble x.toNat 255 then Except.ok (output x) else Except.error FaultKind.unsupported) = _
    rw [ite_eq_left (Nat.ble_eq_true_of_le (Nat.le_of_lt_succ x.isLt))]
  intro v e
  change (match evalIntToIntCast (byte x) .char with
    | .error k => Except.error k
    | .ok y => Except.ok (y, [e, v, e], entryMemory)) = _
  rw [cast]
