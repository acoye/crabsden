private noncomputable def entry := entryProgForBody Captured.program 0

-- Each assignment must come from the captured instruction, evaluate its
-- operands, type-check its result and write a live destination.
private theorem assign {b i : Nat} {ls mid next : List LocalSlot}
    (dst : Nat) (ty : MirTy) (rhs : Rvalue) (value : Val)
    {bb : BasicBlock}
    (block : Trusted.MirSemantics.getElem? Captured.body_0.basicBlocks b = some bb)
    (instr : Trusted.MirSemantics.getElem? bb.statements i = some (.assign ⟨dst, []⟩ rhs))
    (ht : Trusted.MirSemantics.getElem? Captured.body_0.locals dst = some ty)
    (he : evalRvalue Captured.body_0.locals ls entryMemory ty rhs =
      .ok (value, mid, entryMemory))
    (hv : checkVal value ty = true)
    (hl : Trusted.MirSemantics.getElem? mid dst = some (.immediate none))
    (hs : Trusted.MirSemantics.setElem? mid dst (.immediate (some value)) = some next) :
    evalStep entry 0 (mkState b i ls) = .step (mkState b (i + 1) next) := by
  have active : activeFrameBody entry
      { defId := 0, blockIdx := b, stmtIdx := i, locals := ls } = some Captured.body_0 := rfl
  unfold evalStep
  dsimp only [mkState]
  rw [active]
  dsimp only
  rw [block]
  dsimp only
  rw [instr]
  dsimp only [attachCallers]
  unfold evalStatement
  dsimp only
  rw [ite_bool_false (by rfl), ht]
  dsimp only
  rw [he]
  dsimp only
  unfold writePlace
  rw [ite_bool_false (by rw [hv]; rfl), hl]
  dsimp only
  rw [hs]
