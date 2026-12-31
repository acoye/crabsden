import Proof
import Lean.Util.CollectAxioms
import Lean.Elab.BuiltinEvalCommand

example : Expected.claim := Proof.verify
example : Trusted.MirSemantics.@UNIT_THEOREM@ ⟨Captured.program, Spec.specs⟩ := Proof.verify

run_cmd do
  let .thmInfo info ← Lean.getConstInfo ``Proof.verify
    | throwError "Proof.verify must be a theorem"
  unless info.type == Lean.mkConst ``Expected.claim do
    throwError "Proof.verify must state Expected.claim directly"
  let approved : Array Lean.Name := #[@APPROVED_AXIOMS@]
  let actual ← Lean.collectAxioms ``Proof.verify
  unless actual.all approved.contains && approved.all actual.contains do
    throwError "unexpected axioms for Proof.verify: {actual}"
