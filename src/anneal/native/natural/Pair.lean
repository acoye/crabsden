noncomputable def contract (p : Program) : Prop :=
  (∃ caller leaf, p.bodies = [caller, leaf] ∧ p.entryDefId = 0 ∧
    caller.identity = "rust-path-v1::__ROOT__" ∧ caller.argumentCount = 1 ∧
    caller.isUnsafe = false ∧ leaf.identity = "rust-path-v1::__CALLEE__" ∧
    leaf.argumentCount = 1 ∧ leaf.isUnsafe = false) ∧
  guarded (entryProgForBody p 1) ∧
-- INCLUDE Bound
