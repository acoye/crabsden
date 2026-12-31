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
  .returned ⟨byte x, (input x).callerMem⟩

-- A single witness works for every type family, including those with data.
def Transport (a b : Nat) : Type 1 :=
  (P : Nat → Type 0) → P a → P b

def preserves (x : BitVec 8) (out : TerminalOut) : Prop :=
  ∃ y : BitVec 8, out = result y ∧ y = x ∧ Nonempty (Transport x.toNat y.toNat)

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ x : BitVec 8,
    let entry := entryProgForBody p 0
    SatisfiesPost entry (input x) (preserves x) ∧ ¬ Diverges entry (input x) ∧
      Behavior entry (input x) (result x) ∧ preserves x (result x)

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
