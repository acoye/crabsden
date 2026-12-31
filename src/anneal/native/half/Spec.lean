module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def byte (x : BitVec 8) : Val :=
  .scalar ⟨.i8, false, BitVec.ofNat 128 x.toNat⟩

def input (x : BitVec 8) : Query := { args := [byte x] }

def result (x : BitVec 8) : TerminalOut :=
  .returned ⟨byte (BitVec.ofNat 8 (x.toNat / 2)), (input x).callerMem⟩

-- The two addends are the actual returned byte widened to a natural.
def doubles (x : BitVec 8) (out : TerminalOut) : Prop :=
  ∃ y : BitVec 8, out = .returned ⟨byte y, (input x).callerMem⟩ ∧
    y.toNat + y.toNat = x.toNat

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ x : BitVec 8,
    let entry := entryProgForBody p 0
    Behavior entry (input x) (result x) ∧ ¬ Diverges entry (input x) ∧
      (x.toNat % 2 = 0 → SatisfiesPost entry (input x) (doubles x))

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
