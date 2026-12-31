module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def word (x : BitVec 64) : Val :=
  .scalar ⟨.isize, false, BitVec.ofNat 128 x.toNat⟩

def input (x : BitVec 64) : Query := { args := [word x] }

def result (x : BitVec 64) : TerminalOut :=
  .returned ⟨word x, (input x).callerMem⟩

def requiresEq (x : BitVec 64) (wanted : Nat) : Prop := x.toNat = wanted

def ensuresEq (wanted : Nat) (out : TerminalOut) : Prop :=
  ∃ y : BitVec 64, out = result y ∧ y.toNat = wanted

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ p.entryDefId = 0 ∧ p.pointerWidthBits = 64 ∧
    body.identity = "rust-path-v1::__ROOT__" ∧ body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ x : BitVec 64, requiresEq x x.toNat ∧
    ∀ wanted : Nat, requiresEq x wanted →
      let entry := entryProgForBody p 0
      SatisfiesPost entry (input x) (ensuresEq wanted) ∧
        ¬ Diverges entry (input x) ∧ Behavior entry (input x) (result x) ∧
        ensuresEq wanted (result x)

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
