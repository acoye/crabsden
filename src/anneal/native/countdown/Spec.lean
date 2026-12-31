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
  .returned ⟨byte 0, (input x).callerMem⟩

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ x : BitVec 8,
    let entry := entryProgForBody p 0
    SatisfiesPost entry (input x) (fun out => out = result x) ∧
      ¬ Diverges entry (input x) ∧ Behavior entry (input x) (result x)

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
