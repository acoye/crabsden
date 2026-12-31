module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def guardedInput (first second : Bool) : Query := { args := [.bool first, .bool second] }

def result (x : Bool) : TerminalOut := .returned ⟨.bool x, ⟨[]⟩⟩

noncomputable def returns (p : Program) (q : Query) (x : Bool) : Prop :=
  SatisfiesPost p q (fun out => out = result x) ∧
  ¬ Diverges p q ∧ Behavior p q (result x)

def allowed (first : Bool) : Prop := first = true

noncomputable def guarded (p : Program) : Prop :=
  ∀ first second : Bool, allowed first → returns p (guardedInput first second) second

-- INCLUDE Contract

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
