//! Non-executing source and proof discovery. The scanner never invokes Cargo.
use crate::{
    Diagnostic, Result, forward, modules,
    package::{digest, io},
    reverse,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_SOURCE: u64 = 8 * 1024 * 1024;
const MAX_ENTRIES: usize = 100_000;

/// Load a Rust library or source file, binding any applicable Anneal request.
pub fn convert(
    input: &Path,
    name: &str,
    selected: Option<&str>,
    total: bool,
    bundle: Option<&Path>,
) -> Result<crate::package::Package> {
    let path = entry(input, "rs")?;
    let source = read_source(&path)?;
    let mut session = modules::Session::default();
    let qualified = selected
        .filter(|s| s.contains("::"))
        .map(|s| session.resolve(&path, s, &source, false))
        .transpose()?;
    let (target, text, selected) = match &qualified {
        Some(s) => (&s.source, s.rust.as_str(), Some(s.name.as_str())),
        None => (&path, source.as_str(), selected),
    };
    let discovered = match bundle {
        Some(dir) => {
            if !is_dir(dir)? {
                return Err(Diagnostic::new(
                    "anneal-discovery",
                    "expected an Anneal directory",
                ));
            }
            let request = read_source(&dir.join("request.json"))?;
            let data: serde_json::Value = serde_json::from_str(&request)
                .map_err(|_| Diagnostic::new("anneal-discovery", "malformed request"))?;
            let root = data
                .pointer("/scope/roots/0")
                .and_then(|v| v.as_str())
                .ok_or_else(|| Diagnostic::new("anneal-discovery", "request is missing a root"))?;
            Some((dir.to_owned(), selected.unwrap_or(root).to_owned()))
        }
        None => discover(target, text, selected)?,
    };
    let proof = discovered.as_ref().map(|(dir, _)| dir.as_path());
    let selected = discovered
        .as_ref()
        .map(|(_, root)| root.as_str())
        .or(selected);
    let selection = match qualified {
        Some(selection) => selection,
        None => {
            // Retry only failed name resolution in the input. Proof discovery,
            // translation and contract validation errors must stay fatal.
            let total = total || proof.is_some();
            let nested = selected.is_some() && modules::needs_root(&path, &source);
            match forward::lower_in_file(
                &source,
                selected,
                total,
                nested,
                forward::TestMode::RequireGraph,
            ) {
                Ok(lowered) => {
                    return crate::package::from_lowered(
                        &source, name, selected, total, proof, lowered,
                    );
                }
                Err(error) if modules::can_resolve(&error) => {
                    let harness = error.code == "test-context";
                    let Some(function) = selected else {
                        return Err(error);
                    };
                    let retry = session.resolve(&path, function, &source, harness);
                    // A borrowed decoder can establish the exact Read::take
                    // path. Preserve other ambiguous-method diagnostics.
                    if error.code == "ambiguous-method"
                        && !matches!(&retry, Ok(s) if s.evidence.compression_host.is_some())
                    {
                        return Err(error);
                    }
                    retry?
                }
                Err(error) => return Err(error),
            }
        }
    };
    let omits_serde = !selection.evidence.serde_omissions.is_empty();
    let codec = selection.evidence.compression_host.is_some();
    if selection.evidence.unwind_host.is_some() && (total || proof.is_some()) {
        return Err(modules::unwind::contract());
    }
    if selection.evidence.zip_host.is_some() && (total || proof.is_some()) {
        return Err(modules::zip_contract());
    }
    if selection.evidence.png_host.is_some() && (total || proof.is_some()) {
        return Err(png_contract());
    }
    if selection.evidence.filesystem_host.is_some() && (total || proof.is_some()) {
        return Err(filesystem_contract());
    }
    if codec && (total || proof.is_some()) {
        return Err(compression_contract());
    }
    let adapter = selection.evidence.sha256_adapter.is_some();
    let json = selection.evidence.json_adapter.is_some();
    if json && (total || proof.is_some()) {
        return Err(json_contract());
    }
    if selection.evidence.cargo_context.is_some() && (total || proof.is_some()) {
        return Err(cargo_contract());
    }
    let process = selection.evidence.process_host.is_some();
    if process && (total || proof.is_some()) {
        return Err(crate::process::contract());
    }
    if (selection.evidence.error_parameter.is_some() || selection.evidence.shared_error.is_some())
        && (total || proof.is_some())
    {
        return Err(error_contract());
    }
    if adapter && (total || proof.is_some()) {
        return Err(digest_contract());
    }
    if omits_serde && proof.is_some() {
        return Err(serde_contract());
    }
    let total = total || proof.is_some();
    let selected = Some(selection.name.as_str());
    let lowered = forward::lower_in_file(
        &selection.rust,
        selected,
        total,
        false,
        forward::TestMode::Resolved,
    )?;
    let mut package =
        crate::package::from_lowered(&selection.rust, name, selected, total, proof, lowered)?;
    package.report.input_sha256 = digest(&source);
    if selection.evidence.zip_host.is_some() {
        selection
            .evidence
            .zip_package(&mut package, name, &selection.name)?;
    } else if let Some(host) = &selection.evidence.filesystem_host {
        filesystem_package(&mut package, name, host)?;
    }
    if let Some(host) = &selection.evidence.compression_host {
        compression_package(&mut package, name, host)?;
    }
    if selection.evidence.unwind_host.is_some() {
        modules::unwind::companion(&mut package, name)?;
    }
    if let Some(error) = &selection.evidence.shared_error {
        if selection.evidence.unwind_host.is_none() {
            let rt = package.file("src/lib.rt").ok_or_else(error_contract)?;
            crate::checks::compile(crate::to_rust(rt, name)?)?;
        }
        package.report.obligations.push(format!("Append the original {} as {} to the declarations in resolution.shared_error. Preserve the same concrete Rust type, auto traits, Arc ownership, display, source and downcast behavior. Only the outer variants are tested. The generic projection does not build the original payload crate.",error.argument,error.parameter));
    }
    if let Some(host) = &selection.evidence.png_host {
        let backend = selection.evidence.png_backend.ok_or_else(png_contract)?;
        png_package(&mut package, name, host, backend)?;
    }
    if selection
        .evidence
        .json_operations
        .contains("serialize_argument")
    {
        package.add(
            "adapters/serde_json.rs",
            include_str!("modules/slice/json/serialize_bridge.rs").into(),
        );
        package.report.obligations.push("Import CrabsdenJsonSerialize from the projected library into adapters/serde_json.rs in the original caller. Wrap the borrowed Serialize input as &CrabsdenJsonArgument(data). Keep the original locked serde and serde_json dependencies and features. The adapter runs the original serializer at the original call site and returns its error to expect. Review side effects and possible panics in custom serializers. No Serde implementation or proof transfers.".into());
    } else if json {
        if selection
            .evidence
            .json_operations
            .contains("from_slice_owned")
        {
            selection
                .evidence
                .owned_parser_package(&mut package, name, &selection.name)?;
        }
        let mut bridge = include_str!("modules/slice/json/bridge.rs").to_owned();
        if selection
            .evidence
            .json_operations
            .contains("from_slice_option")
        {
            bridge.push_str(include_str!("modules/slice/json/parse_bridge.rs"));
            package.report.obligations.push("Pass crabsden_parse_json from adapters/serde_json.rs as the final argument with the original locked serde_json 1.0.157 and default features. Parsing stays at the original call site. Only the success value or absence survives .ok(). Review data and recursion bounds before execution.".into());
        }
        package.add("adapters/serde_json.rs", bridge);
        package.report.obligations.push("Use adapters/serde_json.rs in the original Rust caller for checked conversions in both directions. This slice uses CrabsdenJsonValue for an owned serde_json::Value tree. Construct the tree at the input boundary with finite numbers and sorted object keys. Check default dependency features, numeric conversions, indexing and error handling. Byte parsing, pretty printing and original representation are outside this model. No Serde API or proof transfers.".into());
        if !selection.evidence.json_operations.is_empty() {
            package.report.obligations.push("Review resolution.json_operations and compare compact bytes and decoded fields with the original library. Confirm the default number format on the target and bound recursion for nested data. The conversion retains success and failure branches. Exact error and panic messages can change.".into());
        }
    }
    if let Some(context) = &selection.evidence.cargo_context {
        package.report.obligations.push("Pass a shared static CrabsdenCargo as the final argument to the functions in resolution.cargo_context.functions. For each field use the exact compile-time string from the original Cargo target named in resolution.cargo_context.fields. Check the original manifest and build configuration. No build values are captured or read from the migrated environment. No totality or Anneal claim transfers.".into());
        if let Some(adapter) =
            context.test_adapter(name, selection.evidence.process_host.as_ref())?
        {
            // Removing the zero-argument harness must not let an ill-typed
            // test escape the stable Rust compile check.
            let rt = package.file("src/lib.rt").expect("generated library");
            crate::checks::compile(crate::to_rust(rt, name)?)?;
            package.add("adapters/cargo_test.rs", adapter);
            package.report.obligations.push("The selected #[test] is now a callable scenario. The projected library neither registers nor runs it. To restore registration, add the projected Rust library as a dev-dependency and use adapters/cargo_test.rs in the original Cargo test target in place of the selected test. Review all effects before running the harness, including any external commands. The adapter has not been linked or executed by this conversion.".into());
        }
    }
    if process {
        package
            .report
            .obligations
            .push(crate::process::OBLIGATION.into());
    }
    if adapter {
        package.report.obligations.push("This slice translates local sha2 0.10 Sha256 computations to a portable SHA-256 implementation. Review the resolved dependency, byte conversions, message length below 2^64 bits, resource limits and the target's execution properties. No proof or certification of the original library carries over.".into());
    }
    if !selection.evidence.renamed.is_empty() {
        package.report.obligations.push("Review resolution.renamed for dependency names changed during module flattening. Use the generated names when referring to these helpers in integration code.".into());
    }
    if selection.models_error {
        package.report.obligations.push("Crabsden modeled thiserror 2 declarations with explicit trait implementations. Check the actual dependency, display messages, sources and conversions. No procedural macro was executed.".into());
    }
    if let Some(p) = &selection.evidence.error_parameter {
        let arguments = std::iter::once(format!("{} ({})", p.argument, p.package_version))
            .chain(
                p.additional
                    .iter()
                    .map(|a| format!("{} ({})", a.argument, a.package_version)),
            )
            .collect::<Vec<_>>()
            .join(", ");
        let functions = if p.functions.is_empty() {
            ""
        } else {
            " and the functions in resolution.error_parameter.functions"
        };
        package.report.obligations.push(format!(
            "Specialize {}{functions} with {arguments} in order to recover the original error payloads. Check the Cargo.lock digest, dependency identity and features before integration. No external error crate was linked.",
            p.type_path
        ));
        if p.json_from_slice {
            let rt = package.file("src/lib.rt").ok_or_else(error_contract)?;
            let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
            let mut source = projection
                .file("src/lib.rs")
                .ok_or_else(error_contract)?
                .to_owned();
            let (features, adapter) = p.parser_adapter(&selection.name)?;
            let manifest = include_str!("../runtime/json_parser/Cargo.toml")
                .replace("default = []", &format!("default = [{features}]"));
            source.push_str(&format!("\n{adapter}\n"));
            package.add("adapters/serde_json_parser/Cargo.toml", manifest);
            package.add(
                "adapters/serde_json_parser/Cargo.lock",
                include_str!("../runtime/json_parser/Cargo.lock").into(),
            );
            package.add(
                "adapters/serde_json_parser/src/bridge.rs",
                include_str!("../runtime/json_parser/src/bridge.rs").into(),
            );
            package.add("adapters/serde_json_parser/src/lib.rs", source);
            package.report.obligations.push(format!("The projected parser requires an owned output and a final callback implementing serde_json::from_slice. The generated adapters/serde_json_parser crate binds original::{} to serde 1.0.230 DeserializeOwned and patched serde_json 1.0.157. It restores any omitted foreign From conversions, using patched zip 9.0.5 for ZIP errors when needed. Only the generic projection was compiled. Review features and transitive dependencies against the original lockfile. Build the companion separately with cargo build --locked.",selection.name));
        } else if !p.omitted_from.is_empty()
            && selection.evidence.zip_host.is_none()
            && !selection
                .evidence
                .json_operations
                .contains("from_slice_owned")
        {
            package.report.obligations.push(format!(
                "The projection omits unused foreign From implementations that could overlap. Use the {} variant constructors ({}) directly or restore the concrete From implementations on integration. See resolution.error_parameter.omitted_from.",
                p.type_path, p.omitted_from.join(", ")
            ));
        }
        if !p.related.is_empty() {
            package.report.obligations.push("Specialize each remaining error type and the selected classifier with the ordered arguments in resolution.error_parameter.related. Reuse the same concrete type for every occurrence of each dependency. Check the listed payload versions and restore any overlapping From implementations listed in omitted_from before relying on those conversions.".into());
        }
        if let Some(wrapper) = &p.wrapper
            && !p.wrapper_payloads.is_empty()
        {
            let extra = p
                .wrapper_payloads
                .iter()
                .map(|a| format!("{} ({}) for {}", a.argument, a.package_version, a.variant))
                .collect::<Vec<_>>()
                .join(", ");
            package.report.obligations.push(format!("For {wrapper} and the functions in resolution.error_parameter.wrapper_functions, append {extra} in the listed order. The projection omits their overlapping From implementations. Use the wrapper variant constructors directly or restore the concrete conversions on integration."));
        } else if let Some(wrapper) = &p.wrapper {
            package.report.obligations.push(format!("Specialize the enclosing error {wrapper} with the same arguments in the same order."));
        }
    }
    if omits_serde {
        package.report.obligations.push("This function slice omits Serde 1 implementations and does not preserve the serialization API. Review dispatch and dependency resolution. To restore that API, verify the source hashes in resolution, recover imports, named default functions and omitted implementation blocks from their original modules, restore the attributes in serde_omissions on their declaring types and fields, enable serde's derive feature and recheck the original crate.".into());
    }
    package.report.resolution = Some(selection.evidence);
    Ok(package)
}

// Publish a usable binding without invoking a build script, importing a
// source manifest, or trusting an application-supplied crate during migration.
fn filesystem_contract() -> Diagnostic {
    Diagnostic::new(
        "totality-filesystem",
        "external filesystem operations cannot carry a totality or Anneal claim",
    )
}

fn filesystem_package(
    package: &mut crate::package::Package,
    name: &str,
    host: &modules::HostBinding,
) -> Result<()> {
    let rt = package.file("src/lib.rt").expect("generated library");
    let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
    let mut source = projection
        .file("src/lib.rs")
        .ok_or_else(filesystem_contract)?
        .to_owned();
    source.push_str("\n::core::include!(\"bridge.rs\");\n");
    package.add(
        "adapters/rustix/Cargo.toml",
        include_str!("../runtime/filesystem/Cargo.toml").into(),
    );
    package.add(
        "adapters/rustix/Cargo.lock",
        include_str!("../runtime/filesystem/Cargo.lock").into(),
    );
    package.add(
        "adapters/rustix/src/bridge.rs",
        host.filesystem_bridge().into(),
    );
    package.add("adapters/rustix/src/lib.rs", source);
    if host.operations.contains("rustix::fs::Dir::read_from") {
        package.report.obligations.push("The directory host must also implement CrabsdenDirectory. Preserve immediate and per-entry errors, native order, file types and C string bytes, including dot entries. Do not follow links to synthesize a file type.".into());
    }
    package.report.obligations.push("Pass a trusted CrabsdenFilesystem as the final argument to resolution.filesystem_host.functions. Use the adapters/rustix companion on Unix to preserve native open flags, raw path bytes, descriptor ownership and OS error numbers. Check target and feature parity, symlink handling and permitted directories before execution. Conversion never runs the filesystem calls. No proof transfers.".into());
    Ok(())
}

fn png_package(
    package: &mut crate::package::Package,
    name: &str,
    host: &modules::HostBinding,
    backend: modules::PngBackend,
) -> Result<()> {
    let rt = package.file("src/lib.rt").expect("generated library");
    let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
    let mut source = projection
        .file("src/lib.rs")
        .ok_or_else(png_contract)?
        .to_owned();
    source.push_str("\n::core::include!(\"bridge.rs\");\n");
    if let Some(scenario) = &host.test_scenario {
        let selected = syn::parse_str::<syn::Ident>(scenario).map_err(|_| png_contract())?;
        let wrapper: syn::ItemFn = syn::parse_quote! {
            #[test]
            fn crabsden_png_test() { crate::#selected(crate::CrabsdenPng018); }
        };
        let wrapper = quote::quote!(#wrapper);
        source.push_str(&format!("{wrapper}\n"));
    }
    let manifest = match backend {
        modules::PngBackend::MinizOxide => include_str!("../runtime/png/Cargo.toml"),
        modules::PngBackend::ZlibRs => include_str!("../runtime/png/Cargo.zlib-rs.toml"),
    };
    package.add("adapters/png/Cargo.toml", manifest.into());
    package.add(
        "adapters/png/Cargo.lock",
        include_str!("../runtime/png/Cargo.lock").into(),
    );
    package.add(
        "adapters/png/src/bridge.rs",
        include_str!("../runtime/png/src/bridge.rs").into(),
    );
    package.add("adapters/png/src/lib.rs", source);
    package.report.obligations.push("Pass a trusted CrabsdenPng to each function in resolution.png_host. The adapters/png companion implements CrabsdenPng018 with png 0.18.1 and registers test_scenario when present. Compare active compression features and writer behavior with the original build. Review output paths, image sizes, failures and panics before running. Conversion never builds or runs the companion. No proof transfers.".into());
    Ok(())
}

fn png_contract() -> Diagnostic {
    Diagnostic::new(
        "totality-png",
        "an external PNG encoder cannot carry a totality or Anneal claim",
    )
}

fn compression_package(
    package: &mut crate::package::Package,
    name: &str,
    host: &modules::CompressionHost,
) -> Result<()> {
    let rt = package.file("src/lib.rt").expect("generated library");
    let projection = crate::checks::compile(crate::to_rust(rt, name)?)?;
    let mut source = projection
        .file("src/lib.rs")
        .ok_or_else(compression_contract)?
        .to_owned();
    source.push_str("\n::core::include!(\"bridge.rs\");\n");
    if let Some(scenario) = &host.test_scenario {
        let selected =
            syn::parse_str::<syn::Ident>(scenario).map_err(|_| compression_contract())?;
        let wrapper: syn::ItemFn = syn::parse_quote! {
            #[test]
            fn crabsden_codec_test() { crate::#selected(crate::CrabsdenFlate2); }
        };
        let wrapper = quote::quote!(#wrapper);
        source.push_str(&format!("{wrapper}\n"));
    }
    package.add(
        "adapters/flate2/Cargo.toml",
        include_str!("../runtime/compression/Cargo.toml").into(),
    );
    package.add(
        "adapters/flate2/Cargo.lock",
        include_str!("../runtime/compression/Cargo.lock").into(),
    );
    package.add(
        "adapters/flate2/src/bridge.rs",
        include_str!("../runtime/compression/src/bridge.rs").into(),
    );
    package.add("adapters/flate2/src/lib.rs", source);
    package.report.obligations.push("Pass a trusted CrabsdenCompression value to the functions in resolution.compression_host. The adapters/flate2 companion package binds CrabsdenFlate2 with default flate2 1.1.10 features and a separate reviewed lockfile. Compare the active backend and transitive versions with the original build. Review stream limits, framing, trailing bytes, flush modes and failures. The companion registers a test_scenario when present. Its dependencies and tests are never built or run by the converter. No codec proof transfers.".into());
    Ok(())
}

fn compression_contract() -> Diagnostic {
    Diagnostic::new(
        "totality-compression",
        "an external compression host cannot carry a totality or Anneal claim",
    )
}

fn cargo_contract() -> Diagnostic {
    Diagnostic::new(
        "cargo-contract",
        "an external Cargo build context cannot carry a totality or Anneal claim",
    )
}

fn json_contract() -> Diagnostic {
    Diagnostic::new(
        "totality-json",
        "an adapted JSON tree cannot carry a totality or Anneal claim",
    )
}

fn error_contract() -> Diagnostic {
    Diagnostic::new(
        "error-contract",
        "a parameterized error requires safety mode without an authored Anneal contract",
    )
}

fn digest_contract() -> Diagnostic {
    Diagnostic::new(
        "digest-contract",
        "a translated digest dependency requires safety mode without an authored Anneal contract",
    )
}

fn serde_contract() -> Diagnostic {
    Diagnostic::new(
        "unsupported-derive",
        "an Anneal contract requires the original serialization declarations",
    )
}

/// Read a UTF-8 regular file, never following a final symlink.
pub fn read_source(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).map_err(io)?;
    if !meta.is_file() || meta.len() > MAX_SOURCE {
        return Err(Diagnostic::new(
            "source",
            "expected a regular source file of at most 8 MiB",
        ));
    }
    let mut text = String::new();
    fs::File::open(path)
        .map_err(io)?
        .take(MAX_SOURCE + 1)
        .read_to_string(&mut text)
        .map_err(io)?;
    if text.len() as u64 > MAX_SOURCE {
        return Err(Diagnostic::new(
            "source",
            "file exceeded the source limit during reading",
        ));
    }
    Ok(text)
}

/// A source root can be a file or a conventional library package.
pub fn entry(input: &Path, extension: &str) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(input).map_err(io)?;
    if meta.is_file() && input.extension().is_some_and(|ext| ext == extension) {
        return Ok(input.to_owned());
    }
    if meta.is_dir() && is_dir(&input.join("src"))? {
        let path = input.join("src").join(format!("lib.{extension}"));
        if path.try_exists().map_err(io)? {
            return Ok(path);
        }
    }
    Err(Diagnostic::new(
        "entry",
        format!("supply a .{extension} file or a package with src/lib.{extension}"),
    ))
}

fn is_dir(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_symlink() => Err(Diagnostic::new(
            "symlink",
            "refusing a linked source or proof directory",
        )),
        Ok(meta) => Ok(meta.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io(e)),
    }
}

pub(crate) fn candidates(base: &Path, depth: u8, dirs: &mut BTreeSet<PathBuf>) -> Result<()> {
    if !is_dir(base)? {
        return Ok(());
    }
    let request = base.join("request.json");
    match fs::symlink_metadata(&request) {
        Ok(_) => {
            dirs.insert(base.to_owned());
            if dirs.len() > 1024 {
                return Err(Diagnostic::new(
                    "proof-limit",
                    "too many candidate proof requests",
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(io(e)),
    }
    if depth > 0 {
        for e in fs::read_dir(base).map_err(io)?.take(1025).enumerate() {
            if e.0 >= 1024 {
                return Err(Diagnostic::new(
                    "proof-limit",
                    "select an explicit Anneal bundle for this proof tree",
                ));
            }
            let item = e.1.map_err(io)?;
            if item.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let ty = item.file_type().map_err(io)?;
            if ty.is_symlink() {
                return Err(Diagnostic::new(
                    "symlink",
                    "refusing a linked entry in proof discovery",
                ));
            }
            if ty.is_dir() {
                candidates(&item.path(), depth - 1, dirs)?;
            }
        }
    }
    Ok(())
}

/// Resolve a matching single-root request. Discovery ends at the nearest Cargo
/// package, without scanning ancestor workspaces or resolving symlinks.
pub fn discover(
    source_path: &Path,
    source: &str,
    selected: Option<&str>,
) -> Result<Option<(PathBuf, String)>> {
    let file = source_path.canonicalize().map_err(io)?;
    let parent = file
        .parent()
        .ok_or_else(|| Diagnostic::new("source", "no parent for source"))?;
    let mut dirs = BTreeSet::new();
    candidates(parent, 0, &mut dirs)?;
    candidates(&parent.join("anneal"), 0, &mut dirs)?;
    let root = parent
        .ancestors()
        .find(|p| p.join("Cargo.toml").is_file())
        .unwrap_or(parent);
    candidates(&root.join("proofs"), 3, &mut dirs)?;
    if dirs.is_empty() {
        return Ok(None);
    }
    let parsed = forward::parse(source)?;
    let functions: Vec<_> = parsed
        .items
        .iter()
        .filter_map(|item| match item {
            syn::Item::Fn(f) => Some(f.sig.ident.to_string()),
            _ => None,
        })
        .collect();
    let mut found = None;
    for dir in dirs {
        let text = read_source(&dir.join("request.json"))?;
        let req: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
            Diagnostic::new("anneal-discovery", "malformed request in proof search path")
        })?;
        let roots = req
            .pointer("/scope/roots")
            .and_then(|v| v.as_array())
            .ok_or_else(|| {
                Diagnostic::new("anneal-discovery", "request is missing selected roots")
            })?;
        for function in &functions {
            if selected.is_some_and(|s| s != function) || !roots.iter().any(|r| r == function) {
                continue;
            }
            if selected.is_none() && parsed.items.len() != 1 {
                return Err(Diagnostic::new(
                    "anneal-selection",
                    "a proof applies to a function in this file. Select its root with --function",
                ));
            }
            if found.replace((dir.clone(), function.clone())).is_some() {
                return Err(Diagnostic::new(
                    "anneal-ambiguous",
                    "multiple matching requests. Select a bundle with --anneal",
                ));
            }
        }
    }
    Ok(found)
}

#[derive(Debug, Serialize)]
pub struct Inventory {
    pub files: Vec<Unit>,
    pub functions: usize,
    pub eligible: usize,
    pub rejected_files: usize,
}
#[derive(Debug, Serialize)]
pub struct Unit {
    pub path: PathBuf,
    pub input_sha256: Option<String>,
    pub functions: Vec<forward::FunctionInfo>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub resolutions: BTreeMap<String, modules::Resolution>,
    pub erasures: Option<usize>,
    pub error: Option<Diagnostic>,
}

fn gather(path: &Path, files: &mut Vec<PathBuf>, budget: &mut usize) -> Result<()> {
    let mut todo = vec![path.to_owned()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(dir).map_err(io)? {
            *budget = budget
                .checked_sub(1)
                .ok_or_else(|| Diagnostic::new("tree-limit", "inspect a smaller tree"))?;
            let entry = entry.map_err(io)?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.')
                || matches!(
                    name.to_str(),
                    Some("target" | "node_modules" | "vendor" | "bazel-out" | "bazel-bin")
                )
            {
                continue;
            }
            let ty = entry.file_type().map_err(io)?;
            if ty.is_dir() {
                todo.push(entry.path());
            } else if ty.is_file()
                && matches!(
                    entry.path().extension().and_then(|s| s.to_str()),
                    Some("rs" | "rt")
                )
            {
                files.push(entry.path());
            }
        }
    }
    Ok(())
}

/// Inventory candidate functions without executing build scripts or macros.
/// Eligibility is a syntactic preflight and never a proof.
pub fn inspect(path: &Path) -> Result<Inventory> {
    let mut files = vec![];
    if is_dir(path)? {
        gather(path, &mut files, &mut { MAX_ENTRIES })?;
    } else {
        if !matches!(path.extension().and_then(|x| x.to_str()), Some("rt" | "rs")) {
            return Err(Diagnostic::new("source", "expected a .rs or .rt file"));
        }
        files.push(path.to_owned());
    }
    files.sort();
    let mut result = Inventory {
        files: vec![],
        functions: 0,
        eligible: 0,
        rejected_files: 0,
    };
    let mut session = modules::Session::default();
    for file in files {
        let relative = file
            .strip_prefix(path)
            .ok()
            .filter(|v| !v.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new(file.file_name().unwrap_or_default()));
        let mut unit = Unit {
            path: relative.to_owned(),
            input_sha256: None,
            functions: vec![],
            resolutions: BTreeMap::new(),
            erasures: None,
            error: None,
        };
        let check = read_source(&file).and_then(|source| {
            unit.input_sha256 = Some(crate::package::digest(&source));
            if file.extension().is_some_and(|x| x == "rt") {
                let prepared = crate::crate_target::tls_runtime::prepare(&source, false)?;
                unit.erasures = Some(reverse::project(&prepared.text)?.erasures.len());
            } else {
                unit.functions = forward::inspect_file(
                    &source,
                    modules::needs_root(&file, &source),
                    forward::TestMode::RequireGraph,
                )?;
                for function in &mut unit.functions {
                    if !function
                        .diagnostics
                        .first()
                        .is_some_and(modules::can_resolve)
                    {
                        continue;
                    }
                    let harness = function.diagnostics[0].code == "test-context";
                    let retry = session
                        .resolve(&file, &function.name, &source, harness)
                        .and_then(|selection| {
                            if function.diagnostics[0].code == "ambiguous-method"
                                && selection.evidence.compression_host.is_none()
                            {
                                return Err(function.diagnostics[0].clone());
                            }
                            if selection.evidence.json_adapter.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(json_contract());
                            }
                            if selection.evidence.process_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(crate::process::contract());
                            }
                            if selection.evidence.zip_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(modules::zip_contract());
                            }
                            if selection.evidence.png_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(png_contract());
                            }
                            if selection.evidence.compression_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(compression_contract());
                            }
                            if selection.evidence.unwind_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(modules::unwind::contract());
                            }
                            if selection.evidence.filesystem_host.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(filesystem_contract());
                            }
                            if selection.evidence.cargo_context.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(cargo_contract());
                            }
                            if (selection.evidence.error_parameter.is_some()
                                || selection.evidence.shared_error.is_some())
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(error_contract());
                            }
                            if selection.evidence.sha256_adapter.is_some()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(digest_contract());
                            }
                            if !selection.evidence.serde_omissions.is_empty()
                                && discover(&file, &source, Some(&function.name))?.is_some()
                            {
                                return Err(serde_contract());
                            }
                            forward::lower_in_file(
                                &selection.rust,
                                Some(&selection.name),
                                selection.thread_locals
                                    && discover(&file, &source, Some(&function.name))?.is_some(),
                                false,
                                forward::TestMode::Resolved,
                            )?;
                            Ok(selection.evidence)
                        });
                    match retry {
                        Ok(evidence) => {
                            function.eligible = true;
                            function.diagnostics.clear();
                            unit.resolutions.insert(function.name.clone(), evidence);
                        }
                        Err(error) if harness => {
                            // This is a mandatory second pass, not an
                            // alternative to a source-level rejection.
                            function.diagnostics[0] = error;
                        }
                        Err(error) if !function.diagnostics.contains(&error) => {
                            function.diagnostics.push(error);
                        }
                        Err(_) => (),
                    }
                }
            }
            Ok(())
        });
        if let Err(err) = check {
            result.rejected_files += 1;
            unit.error = Some(err);
        }
        result.functions += unit.functions.len();
        result.eligible += unit.functions.iter().filter(|f| f.eligible).count();
        result.files.push(unit);
    }
    Ok(result)
}
