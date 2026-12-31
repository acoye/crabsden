private theorem widen (x : BitVec __BITS__) :
    (BitVec.ofNat 128 x.toNat).toNat = x.toNat := by
  apply Nat.mod_eq_of_lt
  exact Nat.lt_of_lt_of_le x.isLt (by decide)

private theorem valid (x : BitVec __BITS__) : checkVal (__ENCODE__ x) (.int .__WIDTH__ false) = true := by
  apply checkVal_scalar_of_toNat_lt
  rw [widen]
  exact x.isLt

private theorem canonical {v : Val} (h : checkVal v (.int .__WIDTH__ false) = true) :
    ∃ x : BitVec __BITS__, v = __ENCODE__ x := by
  let ⟨bits, hv, ht⟩ := checkVal_int_iff.mp h
  have he : bits.toNat % __MODULUS__ = bits.toNat :=
    (toNat_truncateBits .__WIDTH__ bits).symm.trans (congrArg BitVec.toNat ht)
  let x := BitVec.ofNat __BITS__ bits.toNat
  have hx : x.toNat = bits.toNat := he
  have hb : BitVec.ofNat 128 x.toNat = bits := by
    apply bitVec_eq_of_toNat_eq
    rw [widen, hx]
  exact ⟨x, by rw [hv, __ENCODE__, hb]⟩
