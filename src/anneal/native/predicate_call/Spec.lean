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

def preserves (x : BitVec 8) (P : Nat → Type 0) (out : TerminalOut) : Prop :=
  ∃ y : BitVec 8, out = result y ∧ y = x ∧ Nonempty (P y.toNat)

noncomputable def contract (p : Program) : Prop :=
  (∃ caller helper, p.bodies = [caller, helper] ∧ p.entryDefId = 0 ∧
    caller.identity = "rust-path-v1::__ROOT__" ∧ caller.argumentCount = 1 ∧
    caller.isUnsafe = false ∧ helper.identity = "rust-path-v1::__CALLEE__" ∧
    helper.argumentCount = 1 ∧ helper.isUnsafe = false) ∧
  ∀ (x : BitVec 8) (P : Nat → Type 0), P x.toNat →
    let entry := entryProgForBody p 0
    SatisfiesPost entry (input x) (preserves x P) ∧ ¬ Diverges entry (input x) ∧
      Behavior entry (input x) (result x) ∧ preserves x P (result x)

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
