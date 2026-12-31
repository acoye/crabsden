//! One immutable Rust tree, one private staging directory per selected body.
//! Only the complete set of fresh audits can upgrade a report.
use super::{Export, NativeToolchain, Package, Result, SelectedUnit, receipt, reject, runner};
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Debug, Serialize)]
pub struct ProofJob {
    #[serde(flatten)]
    pub unit: SelectedUnit,
    pub request: String,
    pub proof_root: String,
    pub spec_sha256: String,
}

pub(super) struct Layout {
    pub index: Option<usize>,
    pub request: String,
    pub root: String,
    pub spec: String,
    pub proof: String,
}

impl Layout {
    // Indexes are assigned after sorting canonical paths. Never use an
    // input symbol or a path read from a report as a filesystem component.
    pub fn new(index: Option<usize>) -> Self {
        let suffix = index.map(|i| format!("_{:04}", i + 1)).unwrap_or_default();
        let root = format!("anneal{suffix}");
        Self {
            index,
            request: format!("request{suffix}.json"),
            spec: format!("{root}/Spec.lean"),
            proof: format!("{root}/Proof.lean"),
            root,
        }
    }

    pub fn selected<'a>(&self, pkg: &'a Package) -> Result<(&'a SelectedUnit, &'a str)> {
        let invalid = || reject("inconsistent native proof inventory");
        let formal = pkg.report().formal.as_ref().ok_or_else(invalid)?;
        if formal.mode != Export::EmitAnneal || formal.status != "proof_generated_unverified" {
            return Err(invalid());
        }
        let (unit, spec) = match self.index {
            None if formal.selected_units.is_empty() => (
                formal.selected_unit.as_ref().ok_or_else(invalid)?,
                formal.spec_sha256.as_deref().ok_or_else(invalid)?,
            ),
            Some(index) if formal.selected_unit.is_none() && formal.spec_sha256.is_none() => {
                let job = formal.selected_units.get(index).ok_or_else(invalid)?;
                if job.request != self.request || job.proof_root != self.root {
                    return Err(invalid());
                }
                (&job.unit, job.spec_sha256.as_str())
            }
            _ => return Err(invalid()),
        };
        if unit.audit.is_some() {
            return Err(invalid());
        }
        Ok((unit, spec))
    }
}

pub(super) fn verify(pkg: &mut Package, tools: &NativeToolchain) -> Result<()> {
    let start = Instant::now();
    verify_with(pkg, |pkg, layout| {
        let remaining = Duration::from_secs(900).saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(reject("Anneal verification budget exhausted"));
        }
        runner::run(pkg, tools, layout, remaining)
    })
}

pub(super) fn verify_with(
    pkg: &mut Package,
    mut run: impl FnMut(&Package, &Layout) -> Result<Vec<u8>>,
) -> Result<()> {
    let formal = pkg
        .report()
        .formal
        .as_ref()
        .ok_or_else(|| reject("missing native proof inventory"))?;
    let count = formal.selected_units.len();
    let mut audits = Vec::new();
    for index in 0..count.max(1) {
        let layout = Layout::new((count != 0).then_some(index));
        let (unit, _) = layout.selected(pkg)?;
        let audited = run(pkg, &layout)
            .and_then(|bytes| receipt::check_at(&bytes, pkg, &layout))
            .map_err(|mut err| {
                err.message = format!("{}: {}", unit.rattle_function, err.message);
                err
            })?;
        audits.push(audited);
    }
    let formal = pkg.report.formal.as_mut().expect("checked above");
    if let Some(unit) = &mut formal.selected_unit {
        unit.audit = audits.pop();
        formal.status = "selected_unit_verified";
    } else {
        for (job, audit) in formal.selected_units.iter_mut().zip(audits) {
            job.unit.audit = Some(audit);
        }
        formal.status = "selected_units_verified";
    }
    Ok(())
}
