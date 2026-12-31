module
prelude
public import Trusted.MirSemantics

@[expose] public section
namespace Spec
open Trusted.MirAst Trusted.MirSemantics

def byte (x : BitVec 8) : Val :=
  .scalar ⟨.i8, false, BitVec.ofNat 128 x.toNat⟩

def inputs (x y : BitVec 8) : Query :=
  { args := [byte x, byte y] }

-- A maximum is an input which bounds both inputs. Profile v1 has empty
-- caller memory, which the successful return must preserve.
def maximum (x y : BitVec 8) (out : TerminalOut) : Prop :=
  ∃ z : BitVec 8,
    out = .returned ⟨byte z, (inputs x y).callerMem⟩ ∧
    (z = x ∨ z = y) ∧ x.toNat ≤ z.toNat ∧ y.toNat ≤ z.toNat

noncomputable def contract (p : Program) : Prop :=
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 2 ∧ body.isUnsafe = false) ∧
  ∀ x y : BitVec 8,
    let entry := entryProgForBody p 0
    let q := inputs x y
    SatisfiesPost entry q (maximum x y) ∧ ¬ Diverges entry q ∧
      ∃ out, Behavior entry q out ∧ maximum x y out

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩
end Spec
end
