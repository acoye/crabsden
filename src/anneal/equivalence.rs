//! A Lean proof candidate comparing the original record with a reconstruction
//! from AnTT. This does not load the author's proof, nor assert that the
//! generated tactic succeeded. Run Lean separately in a trusted environment.
use super::{Domain, Logic, inverse, lean, reject};
use crate::{Result, package::Package};

pub(crate) fn generate(pkg: &mut Package, logic: &Logic) -> Result<()> {
    let source = pkg
        .file("src/anneal/Spec.lean")
        .ok_or_else(|| reject("missing original specification"))?;
    let specs = pkg
        .file("formal/rattle/specs/Lib.antt")
        .ok_or_else(|| reject("missing AnTT specification"))?;
    let reconstructed = inverse::synthesize(specs, &logic.domain)?;
    if lean::read(&reconstructed, &logic.domain)? != logic.relation {
        return Err(reject("the inverse changed the original relation"));
    }
    let lean::Symbols {
        post,
        contract,
        access,
    } = lean::symbols(source)?;
    let (parameters, helper, rewrite) = match (&logic.domain, access) {
        (Domain::Scalars(args), None) => (
            (0..args.len())
                .map(|i| format!("arg{i}"))
                .collect::<Vec<_>>()
                .join(" "),
            String::new(),
            "",
        ),
        (Domain::Bytes(_), Some(read)) => (
            "query".into(),
            format!("theorem byte_eq : Spec.{read} = Recovered.readByte := by rfl\n\n"),
            "try simp only [byte_eq]\n  ",
        ),
        _ => return Err(reject("inconsistent query for comparison")),
    };

    let proof = format!(
        "import Spec
import Recovered

open Trusted.MirAst Trusted.MirSemantics
set_option autoImplicit false

{helper}theorem post_eq : Spec.{post} = Recovered.postcondition := by
  funext {parameters} out
  apply propext
  unfold Spec.{post} Recovered.postcondition
  {rewrite}grind

theorem roundtrip : Spec.specs = Recovered.specs := by
  unfold Spec.specs Recovered.specs Spec.{contract} Recovered.selectedContract
  rw [post_eq]
  rfl

#print axioms roundtrip
"
    );
    pkg.add("formal/equivalence/Spec.lean", source.to_owned());
    pkg.add(
        "formal/equivalence/Recovered.lean",
        inverse::recovered(&reconstructed)?,
    );
    pkg.add("formal/equivalence/Equivalence.lean", proof);
    pkg.report.obligations.push("Run Lean on formal/equivalence/Equivalence.lean after compiling both specifications. The comparison is a proof candidate for SpecsV2 equality, independent of Rust and Rattle verification.".into());
    Ok(())
}
