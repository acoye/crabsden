module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

-- INCLUDE Values

def input (x : Source) : Query := { args := [argument x] }

def result (x : Source) : TerminalOut :=
  .returned ⟨output x, (input x).callerMem⟩

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ p.entryDefId = 0 ∧
    body.identity = "rust-path-v1::__ROOT__" ∧ body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ x : Source,
    let entry := entryProgForBody p 0
    SatisfiesPost entry (input x) (post x) ∧
      ¬ Diverges entry (input x) ∧ Behavior entry (input x) (result x) ∧ post x (result x)

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
