def input (x : Bool) : Query := { args := [.bool x] }

-- A false argument gives the same return value but violates the guard.
noncomputable def contract (p : Program) : Prop :=
  (∃ caller helper block, p.bodies = [caller, helper] ∧ p.entryDefId = 0 ∧
    caller.identity = "rust-path-v1::__ROOT__" ∧ caller.argumentCount = 1 ∧
    caller.isUnsafe = false ∧ helper.identity = "rust-path-v1::__CALLEE__" ∧
    helper.argumentCount = 2 ∧ helper.isUnsafe = false ∧
    Trusted.MirSemantics.getElem? caller.basicBlocks 0 = some block ∧
    block.terminator = .call 1 [.constant ⟨.bool, .scalar (BitVec.ofNat 128 1)⟩, .move ⟨2, []⟩]
      ⟨0, []⟩ (some 1) .continue_) ∧
  allowed true ∧ guarded (entryProgForBody p 1) ∧
  ∀ x : Bool, returns (entryProgForBody p 0) (input x) x
