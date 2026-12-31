module
prelude
public import Trusted.MirSemantics

@[expose] public section

namespace Spec

open Trusted.MirAst Trusted.MirSemantics

-- Profile v1 admits only the empty caller memory. The result must preserve it.
def call : Query := { args := [], callerMem := ⟨[]⟩ }

def result : TerminalOut :=
  .returned ⟨.scalar ⟨.i8, false, BitVec.ofNat 128 __VALUE__⟩, call.callerMem⟩

noncomputable def contract (p : Program) : Prop :=
  let entry := entryProgForBody p 0
  (∃ body, p.bodies = [body] ∧ body.identity = "rust-path-v1::__ROOT__" ∧
    body.argumentCount = 0 ∧ body.isUnsafe = false) ∧
  SatisfiesPost entry call (fun out => out = result) ∧
  (¬ Diverges entry call) ∧ Behavior entry call result

noncomputable def specs : Specs := ⟨fun _ _ => True, contract⟩

end Spec

end
