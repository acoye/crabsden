//! Pure package construction, content-bound reports and fail-closed publication.
use crate::{Diagnostic, Erasure, Result, anneal, forward, reverse};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Requested logical strength. A generated package is never a successful proof.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Goal {
    Safety,
    Total,
    Contract,
    /// The original authored annotations were recovered and need verification.
    Restored,
    Rust,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub schema: u32,
    pub version: &'static str,
    pub name: String,
    pub goal: Goal,
    pub input_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crate_target: Option<crate::crate_target::TargetReport>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub workspace: BTreeMap<String, crate::crate_target::WorkspaceSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<crate::modules::Resolution>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_harness: Option<TestHarness>,
    pub artifacts: BTreeMap<String, String>,
    pub functions: Vec<String>,
    pub erasures: Vec<Erasure>,
    pub linked_library: Option<LibraryInput>,
    pub obligations: Vec<String>,
    pub anneal: Option<Evidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formal: Option<anneal::FormalEvidence>,
    pub check: Check,
}

/// A selected test was linked, never run. Its proof is a distinct artifact
/// from the production library theorem.
#[derive(Debug, Serialize)]
pub struct TestHarness {
    pub function: String,
    pub compiler: String,
    pub rust_sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theorem_sha256: Option<String>,
}

impl Report {
    pub(crate) fn note_erasures(&mut self, erasures: &[Erasure]) {
        const REVIEW: &str = "Only the portable reference body of each asm fn was translated. Check its preconditions and equivalence to the selected processor implementation separately. Machine instructions were neither assembled nor verified.";
        for erasure in erasures {
            let note = match erasure.kind.as_str() {
                "processor-clause" => REVIEW,
                "named-marker" => {
                    "A private named marker selects a literal-returning blanket implementation through a generated unit type. Review dispatch and recheck the original proof for the underlying type."
                }
                "named-scalar" => {
                    "Named scalar orders use explicit comparison policies over borrowed scalar slices. Review the selected witnesses, comparison effects, floating-point order and original contracts."
                }
                "named-key" => {
                    "Explicit keyed pairs carry transparent wrappers from their named implementation crates. Review constructor conversions, field projections, default dispatch and the original invariants."
                }
                "named-writer" => {
                    "The private unused fmt::Write implementation is retained on an isolated wrapper. Review its original proof and keep the named writer separate from default dispatch."
                }
                "attribute:uses" => {
                    "Review thread-local initialization stages and destructor dependencies. Rust does not check the erased uses paths or their ordering."
                }
                "attribute:keyed_by" => {
                    "Review the retained trait bounds, expected witnesses and invariants. Rust uses default trait dispatch without the erased keyed_by metadata."
                }
                "derive:Drop" => {
                    "Review automatic field destruction and moves after removing the Rattle Drop derive. Rust applies its own drop rules."
                }
                "pin-borrow" | "future-finish" => {
                    "Review pinned storage, polling and cancellation. An empty Future::finish requires a type without drop glue. Rust does not check the erased future contracts."
                }
                "unconditional-bound" => {
                    "Review the original callable's Unconditional requirement. Rust retains the callable signature without enforcing this proof marker."
                }
                "level" | "logic" | "level-argument" => {
                    "Review the source universe bounds and proof instantiations. Rust does not check erased levels or logic clauses."
                }
                _ => continue,
            };
            if !self.obligations.iter().any(|message| message == note) {
                self.obligations.push(note.into());
            }
        }
    }
}

#[derive(Debug, Serialize)]
pub struct LibraryInput {
    pub input_sha256: String,
    pub erasures: Vec<Erasure>,
    pub functions: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct Evidence {
    pub crate_root: String,
    pub crate_name: String,
    pub edition: String,
    pub logic: anneal::Logic,
    pub originals_included: bool,
    pub spec_sha256: String,
    pub proof_sha256: String,
    pub colocated_rust_matches: bool,
}

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Check {
    Generated,
    RustCompiled {
        compiler: String,
    },
    LibraryVerified {
        theorem_sha256: String,
        compiler_sha256: String,
        checked_records: bool,
    },
    ProgramVerified {
        verdict_sha256: String,
        compiler_sha256: String,
        checked_records: bool,
    },
}

/// A generated package. The report can be upgraded only by running the checker.
#[derive(Debug)]
pub struct Package {
    files: BTreeMap<String, String>,
    archive: Option<BTreeMap<String, String>>,
    pub(crate) report: Report,
}

pub(crate) fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes.as_ref()))
}

pub(crate) fn io(e: std::io::Error) -> Diagnostic {
    Diagnostic::new("io", e.to_string())
}

pub(crate) fn valid_name(name: &str) -> Result<()> {
    const RULE: &str = "choose a non-reserved lowercase crate identifier with at most 64 ASCII letters, digits and underscores";
    if name.len() > 64
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(Diagnostic::new("name", RULE));
    }
    if syn::parse_str::<syn::Ident>(name).is_err()
        || matches!(
            name,
            "std"
                | "alloc"
                | "core"
                | "test"
                | "proc_macro"
                | "gen"
                | "ensures"
                | "requires"
                | "ghost"
                | "build"
                | "deps"
                | "examples"
                | "incremental"
        )
    {
        return Err(Diagnostic::new(
            "name",
            format!("{name} is reserved. {RULE}"),
        ));
    }
    Ok(())
}

impl Package {
    pub(crate) fn new(name: &str, goal: Goal, source: &str) -> Result<Self> {
        valid_name(name)?;
        Ok(Self {
            files: BTreeMap::new(),
            archive: None,
            report: Report {
                schema: 1,
                version: env!("CARGO_PKG_VERSION"),
                name: name.into(),
                goal,
                input_sha256: digest(source),
                crate_target: None,
                workspace: BTreeMap::new(),
                resolution: None,
                test_harness: None,
                artifacts: BTreeMap::new(),
                functions: vec![],
                erasures: vec![],
                linked_library: None,
                obligations: vec![],
                anneal: None,
                formal: None,
                check: Check::Generated,
            },
        })
    }

    pub(crate) fn add(&mut self, path: &str, contents: String) {
        self.report.artifacts.insert(path.into(), digest(&contents));
        self.files.insert(path.into(), contents);
    }

    pub fn report(&self) -> &Report {
        &self.report
    }

    /// Include private authored sources only on explicit request. This uses
    /// the very bytes read for translation, without reopening a source file.
    pub fn preserve_anneal(mut self) -> Result<Self> {
        if !matches!(self.report.check, Check::Generated) {
            return Err(Diagnostic::new(
                "archive",
                "preserve inputs before running a checker",
            ));
        }
        let archive = self.archive.take().ok_or_else(|| {
            Diagnostic::new("missing-contract", "an original Anneal bundle is required")
        })?;
        for (path, contents) in archive {
            self.add(&path, contents);
        }
        self.report
            .anneal
            .as_mut()
            .expect("archive requires Anneal")
            .originals_included = true;
        Ok(self)
    }
    pub fn file(&self, path: &str) -> Option<&str> {
        self.files.get(path).map(String::as_str)
    }

    pub(crate) fn stage(&self, dir: &Path) -> Result<()> {
        for (file, contents) in &self.files {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("package path has parent")).map_err(io)?;
            fs::write(path, contents).map_err(io)?;
        }
        Ok(())
    }

    /// Write all files plus migration.json to a new directory. No merging or replacing.
    pub fn publish(&self, destination: &Path) -> Result<()> {
        let stage = temporary_output(destination)?;
        self.stage(stage.path())?;
        let report = serde_json::to_string_pretty(&self.report)
            .map_err(|e| Diagnostic::new("json", e.to_string()))?;
        fs::write(stage.path().join("migration.json"), report + "\n").map_err(io)?;
        publish_directory(stage, destination)
    }
}

pub(crate) fn temporary_output(destination: &Path) -> Result<tempfile::TempDir> {
    if destination.try_exists().map_err(io)? || destination.file_name().is_none() {
        return Err(Diagnostic::new("output", "output must be a new directory"));
    }
    let parent = destination
        .parent()
        .filter(|v| !v.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = tempfile::Builder::new()
        .prefix(".migration-")
        .tempdir_in(parent)
        .map_err(io)?;
    Ok(stage)
}

pub(crate) fn publish_directory(stage: tempfile::TempDir, destination: &Path) -> Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, stage.path(), CWD, destination, RenameFlags::NOREPLACE)
            .map_err(|e| io(e.into()))?;
        let _ = stage.keep();
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (stage, destination);
        return Err(Diagnostic::new(
            "platform",
            "exclusive directory publication requires Linux or macOS",
        ));
    }
    Ok(())
}

/// Convert source to an in-tree Rattle library. A supplied proof always requests totality.
/// Use [crate::checks::verify] to require an independent compiler check before publication.
pub fn to_rattle(
    source: &str,
    name: &str,
    selected: Option<&str>,
    total: bool,
    bundle: Option<&Path>,
) -> Result<Package> {
    let total = total || bundle.is_some();
    let lowered =
        forward::lower_in_file(source, selected, total, false, forward::TestMode::Harness)?;
    from_lowered(source, name, selected, total, bundle, lowered)
}

pub(crate) fn from_lowered(
    source: &str,
    name: &str,
    selected: Option<&str>,
    total: bool,
    bundle: Option<&Path>,
    lowered: forward::Lowered,
) -> Result<Package> {
    let goal = if bundle.is_some() {
        Goal::Contract
    } else if total {
        Goal::Total
    } else {
        Goal::Safety
    };
    let mut pkg = Package::new(name, goal, source)?;
    let test = lowered.selected.as_ref().filter(|f| forward::is_test(f));
    if test.is_some() && bundle.is_some() {
        return Err(Diagnostic::new(
            "test-contract",
            "a selected test cannot import an Anneal contract",
        ));
    }
    if total && lowered.functions.is_empty() {
        return Err(Diagnostic::new(
            "totality",
            "totality requires at least one free function",
        ));
    }
    pkg.report.functions.clone_from(&lowered.functions);
    pkg.report.obligations.clone_from(&lowered.obligations);
    let mut ensures = None;
    let mut tactic = "auto".to_owned();
    if let Some(dir) = bundle {
        let function = lowered.selected.as_ref().ok_or_else(|| {
            Diagnostic::new(
                "selection",
                "select one function when using an Anneal bundle",
            )
        })?;
        anneal::check_types(&lowered.rust)?;
        let contract = anneal::translate(dir, function, name)?;
        let matches = if let Some(other) = contract.rust_source {
            let target = forward::lower(&other, selected, true)?;
            if target.selected.as_ref() != Some(function)
                || executable(&target.rust)? != executable(&lowered.rust)?
            {
                return Err(Diagnostic::new(
                    "stale-source",
                    "Anneal compilation source differs from the selected Rust function",
                ));
            }
            true
        } else {
            false
        };
        let mut archive: BTreeMap<_, _> = contract
            .originals
            .into_iter()
            .map(|(path, text)| (format!("formal/anneal/{path}"), text))
            .collect();
        archive.insert("formal/input.rs".into(), source.to_owned());
        pkg.archive = Some(archive);
        pkg.report.anneal = Some(Evidence {
            crate_root: contract.crate_root,
            crate_name: contract.crate_name,
            edition: contract.edition,
            logic: contract.logic,
            originals_included: false,
            spec_sha256: contract.spec_sha256,
            proof_sha256: contract.proof_sha256,
            colocated_rust_matches: matches,
        });
        if !matches {
            pkg.report.obligations.push("No co-located Rust source. The selected root and signature bind the contract candidate, not an earlier compiled body.".into());
        }
        ensures = Some(contract.ensures);
        tactic = contract.tactic;
        pkg.report.obligations.extend(contract.obligations);
        pkg.add("specs/Lib.antt", contract.specs);
        if let Some(text) = contract.invariants {
            pkg.add("proofs/Invariants.antt", text);
        }
    }
    let body = forward::annotate(&lowered, ensures.as_deref(), total)?;
    let dialect = if total { "" } else { "#![dialect(Rust)]\n" };
    if !total {
        pkg.report.obligations.push("Safety permits panic and divergence. The Rust dialect uses checked panic behavior for overflowing arithmetic.".into());
    }
    let output = format!("#![targets(\"x86_64-linux\")]\n{dialect}{body}");
    let projection = reverse::project(&output)?;
    let retained = executable(&lowered.rust)?;
    if executable(&projection.rust)? != retained {
        return Err(Diagnostic::new(
            "projection",
            "forward conversion changed the selected executable syntax",
        ));
    }
    if let Some(function) = test {
        let rust = rust_package(&output, name, projection, Some(false), "2024")?;
        let checked = crate::checks::compile_test(rust, &forward::name(&function.sig.ident))?;
        pkg.report.test_harness = checked.report.test_harness;
        pkg.report.obligations.push("The selected test was linked with stable rustc and was not executed. Verification requires the separate test theorem.".into());
    }
    pkg.add("src/lib.rt", output);
    if total {
        pkg.add("proofs/Lib.antt",format!("mod proofs {{𝓁}} where\npub from Rattle.core.specs.Lemmas.Auto use {tactic} as default_tactic\n"));
    }
    let deps = if test.is_some() || lowered.needs_std {
        "    deps = [\"//library/std\"],\n"
    } else {
        ""
    };
    let const_eval = if retained
        .items
        .iter()
        .any(|i| matches!(i, syn::Item::Macro(m) if forward::tls::literal(m)))
    {
        "    const_eval = True,\n"
    } else {
        ""
    };
    pkg.add("BUILD.bazel",format!("load(\"//bazel:rules.bzl\", \"rattle_library\")\n\nrattle_library(\n    name = \"{name}\",\n    root = \"src/lib.rt\",\n{deps}{const_eval}    proved = True,\n    proves_on_build = True,\n)\n"));
    Ok(pkg)
}

fn executable(s: &str) -> Result<syn::File> {
    syn::parse_file(s).map_err(|e| Diagnostic::new("projection", e.to_string()))
}

/// Project supported Rattle source into a dependency-free Rust package.
/// The report records proof erasure. No proof is transported to rustc.
pub fn to_rust(source: &str, name: &str) -> Result<Package> {
    let projection = reverse::project(source)?;
    rust_package(source, name, projection, None, "2024")
}

pub(crate) fn rust_package(
    source: &str,
    name: &str,
    mut projection: crate::Projection,
    binary: Option<bool>,
    edition: &str,
) -> Result<Package> {
    let mut pkg = Package::new(name, Goal::Rust, source)?;
    let hosted = crate::process::bind(source, &mut projection.rust)?;
    if hosted {
        pkg.report
            .obligations
            .push(crate::process::OBLIGATION.into());
    }
    let parsed = syn::parse_file(&projection.rust)
        .map_err(|e| Diagnostic::new("projection", e.to_string()))?;
    pkg.report.functions = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(f) => Some(f.sig.ident.to_string()),
            _ => None,
        })
        .collect();
    pkg.report.note_erasures(&projection.erasures);
    pkg.report.erasures = projection.erasures;
    pkg.report.obligations.push("Review erased clauses and caller preconditions. Stable Rust does not check the removed proof or reconstruct runtime guards.".into());
    pkg.report.obligations.push("Review target width, casts, overflow, panics and destruction before reusing this code on another target.".into());
    if binary != Some(false)
        && let Some(main) = parsed.items.iter().find_map(|i| match i {
            syn::Item::Fn(f) if f.sig.ident == "main" => Some(f),
            _ => None,
        })
    {
        let mut rust = projection.rust;
        if !main.sig.generics.params.is_empty() {
            let invalid =
                || Diagnostic::new("entry-point", "cannot safely bind this process entry point");
            let output = crate::process::entry_return(&main.sig).ok_or_else(invalid)?;
            if !hosted
                || main.sig.generics != syn::parse_quote!(<CrabsdenHost: crate::CrabsdenCommand>)
                || !main.attrs.iter().all(|attr| attr.path().is_ident("doc"))
                || entry_names(quote::quote!(#parsed)) != (1, 0)
            {
                return Err(invalid());
            }
            rust.replace_range(main.sig.ident.span().byte_range(), "__rr_entry");
            rust.push_str(&format!(
                "\nfn main(){output} {{\n    __rr_entry::<::std::process::Command>()\n}}\n"
            ));
            pkg.report.obligations.push("Running this binary can execute commands through std::process::Command. Review the program and its environment before execution.".into());
        } else if matches!(&main.sig.output, syn::ReturnType::Type(_,ty)
            if matches!(ty.as_ref(),syn::Type::Path(p) if p.path.is_ident("u8")))
        {
            // Use the AST span to change only the entry symbol. Preserve comments,
            // the entire body and all ordinary returns. Refuse ambiguous uses.
            if entry_names(quote::quote!(#parsed)) != (1, 0)
                || !main.sig.inputs.is_empty()
                || !main.sig.generics.params.is_empty()
            {
                return Err(Diagnostic::new(
                    "entry-point",
                    "cannot safely adapt this u8 entry point to an exit code",
                ));
            }
            rust.replace_range(main.sig.ident.span().byte_range(), "__rr_entry");
            rust.push_str("\nfn main() -> ::std::process::ExitCode {\n    ::std::process::ExitCode::from(__rr_entry())\n}\n");
            pkg.report.obligations.push("Adapted the u8 entry point to std::process::ExitCode. Review platform exit-code conventions.".into());
        }
        pkg.add("src/main.rs", rust);
    } else if binary == Some(true) {
        return Err(Diagnostic::new(
            "entry-point",
            "expected a main function in the binary root",
        ));
    } else {
        pkg.add("src/lib.rs", projection.rust);
    }
    let target = match binary {
        Some(false) => "autobins = false\n".to_string(),
        Some(true) => format!(
            "autolib = false\nautobins = false\n\n[[bin]]\nname = \"{name}\"\npath = \"src/main.rs\"\n"
        ),
        None => String::new(),
    };
    pkg.add("Cargo.toml",format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\npublish = false\n{target}\n[workspace]\n\n[profile.release]\noverflow-checks = true\n\n[lints.rust]\nunsafe_code = \"forbid\"\n"));
    pkg.add(
        "Cargo.lock",
        format!("version = 4\n\n[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
    );
    Ok(pkg)
}

fn entry_names(tokens: proc_macro2::TokenStream) -> (usize, usize) {
    use proc_macro2::TokenTree;
    let mut counts = (0, 0);
    for token in tokens {
        match token {
            TokenTree::Group(g) => {
                let nested = entry_names(g.stream());
                counts.0 += nested.0;
                counts.1 += nested.1;
            }
            TokenTree::Ident(ident) => match ident.to_string().trim_start_matches("r#") {
                "main" => counts.0 += 1,
                "__rr_entry" => counts.1 += 1,
                _ => (),
            },
            _ => (),
        }
    }
    counts
}

/// Project a program and the matching Rattle library it imports by crate name.
pub fn to_rust_program(source: &str, library: &str, name: &str) -> Result<Package> {
    let mut package = to_rust(source, name)?;
    let imported = to_rust(library, name)?;
    if package.file("src/main.rs").is_none() {
        return Err(Diagnostic::new(
            "entry-point",
            "expected a main function with --library",
        ));
    }
    let lib = imported.file("src/lib.rs").ok_or_else(|| {
        Diagnostic::new(
            "entry-point",
            "the library must not contain a main function",
        )
    })?;
    package.add("src/lib.rs", lib.to_owned());
    package.report.note_erasures(&imported.report.erasures);
    package.report.linked_library = Some(LibraryInput {
        input_sha256: imported.report.input_sha256,
        erasures: imported.report.erasures,
        functions: imported.report.functions,
    });
    Ok(package)
}
