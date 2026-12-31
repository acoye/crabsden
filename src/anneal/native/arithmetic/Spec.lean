module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def lower : Nat := __LOW__
def upper : Nat := __HIGH__
def operand : Nat := __OPERAND__
def exactValue (n : Nat) : Nat := n __SYMBOL__ operand
def allowed (x : BitVec 8) : Prop := lower ≤ x.toNat ∧ x.toNat < upper

def byte (x : BitVec 8) : Val :=
  .scalar ⟨.i8, false, BitVec.ofNat 128 x.toNat⟩

def input (x : BitVec 8) : Query := { args := [byte x] }

-- State the exact natural result, without narrowing it to a byte.
def result (x : BitVec 8) : TerminalOut :=
  .returned ⟨.scalar ⟨.i8, false, BitVec.ofNat 128 (exactValue x.toNat)⟩, (input x).callerMem⟩

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  lower < upper ∧ upper ≤ 256 ∧
  ∀ x : BitVec 8, allowed x →
    let entry := entryProgForBody p 0
    exactValue x.toNat < 256 ∧
      SatisfiesPost entry (input x) (fun out => out = result x) ∧
      ¬ Diverges entry (input x) ∧ Behavior entry (input x) (result x)

-- The source precondition restricts only the functional theorem.
noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
