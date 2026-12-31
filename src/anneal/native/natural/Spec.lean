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

def bounded (limit : Nat) (out : TerminalOut) : Prop :=
  ∃ y : BitVec 8, out = result y ∧ y.toNat < limit

noncomputable def returnsBelow (p : Program) (q : Query) (x : BitVec 8) (limit : Nat) : Prop :=
  SatisfiesPost p q (bounded limit) ∧ ¬ Diverges p q ∧
    SatisfiesPost p q (fun out => out = result x) ∧
    Behavior p q (result x) ∧ bounded limit (result x)

noncomputable def guarded (p : Program) : Prop :=
  ∀ (x : BitVec 8) (limit : Nat), x.toNat < limit →
    returnsBelow p (input x) x limit

-- INCLUDE Contract

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
