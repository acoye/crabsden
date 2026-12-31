def initial : BitVec 8 := BitVec.ofNat 8 __VALUE__
def start : Query := { args := [] }

noncomputable def contract (p : Program) : Prop :=
  (∃ caller relay leaf, p.bodies = [caller, relay, leaf] ∧ p.entryDefId = 0 ∧
    caller.identity = "rust-path-v1::__ROOT__" ∧ caller.argumentCount = 0 ∧
    caller.isUnsafe = false ∧ relay.identity = "rust-path-v1::__MIDDLE__" ∧
    relay.argumentCount = 1 ∧ relay.isUnsafe = false ∧
    leaf.identity = "rust-path-v1::__CALLEE__" ∧
    leaf.argumentCount = 1 ∧ leaf.isUnsafe = false) ∧
  guarded (entryProgForBody p 2) ∧
  (__RELAY_BOUND__) ∧
  initial.toNat < __PICK__ ∧ __PICK__ + __DELTA__ = __UPPER__ ∧
  returnsBelow (entryProgForBody p 0) start initial __UPPER__
