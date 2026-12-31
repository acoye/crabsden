noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ p.entryDefId = 0 ∧
    body.identity = "rust-path-v1::__ROOT__" ∧ body.argumentCount = 2 ∧ body.isUnsafe = false) ∧
  guarded (entryProgForBody p 0)
