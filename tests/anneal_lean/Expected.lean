module
prelude
public import Captured
public import Spec

@[expose] public section
def Expected.claim : Prop :=
  Trusted.MirSemantics.UnitTheorem ⟨Captured.program, Spec.specs⟩
end
