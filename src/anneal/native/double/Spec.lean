module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def byte (n : Nat) : Val := .scalar ⟨.i8, false, BitVec.ofNat 128 n⟩
def word (n : Nat) : Val := .scalar ⟨.i16, false, BitVec.ofNat 128 n⟩
def input (x : BitVec 8) (cm : CallerMemory) : Query := ⟨[byte x.toNat], cm⟩

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 1 ∧ body.isUnsafe = false) ∧
  ∀ (x : BitVec 8) (cm : CallerMemory), validCallerMemory cm = true →
    let entry := entryProgForBody p 0
    let q := input x cm
    let result := TerminalOut.returned ⟨word (2 * x.toNat), cm⟩
    SatisfiesPostV2 entry q (fun out => out = result) ∧
      ¬ DivergesV2 entry q ∧ BehaviorV2 entry q result

noncomputable def specs : SpecsV2 := ⟨fun _ _ => True, contract⟩
end Spec
end
