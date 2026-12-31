//! Snapshot a closed graph of path-only Cargo packages. No input manifest,
//! lockfile or configuration is ever handed to Cargo.
use super::input;
use crate::{
    Diagnostic, Result, anneal,
    package::{digest, io, valid_name},
    tree::{self, Language},
};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const MAX_PACKAGES: usize = 33;
const MAX_BYTES: usize = 96 * 1024 * 1024;
const LIB: &str = "src/lib.rs";
const BIN: &str = "src/main.rs";

#[derive(Debug)]
pub(super) struct Graph {
    pub(super) root: String,
    pub(super) nodes: BTreeMap<String, Node>,
}

#[derive(Debug)]
pub(super) struct Node {
    pub(super) binary: bool,
    pub(super) edition: String,
    pub(super) sources: BTreeMap<PathBuf, String>,
    pub(super) deps: BTreeSet<String>,
    pub(super) manifest_sha256: String,
    pub(super) workspace_manifest_sha256: Option<String>,
}

fn invalid(message: &'static str) -> Diagnostic {
    Diagnostic::new("cargo-graph", message)
}

fn crate_name(name: &str) -> Result<()> {
    valid_name(name)?;
    // Each dependency's crate name also becomes a directory component.
    anneal::validate_set(std::iter::once(name))
        .map_err(|_| invalid("expected a portable crate name"))
}

// Cargo resolves edges by the exact package spelling. Rust imports the
// corresponding crate using underscores, including for implicit lib targets.
fn rust_name(package: &str) -> Result<String> {
    let name = package.replace('-', "_");
    crate_name(&name)?;
    Ok(name)
}

// Deliberately closed schemas. In particular no registry resolution, target
// conditions, features, aliases or dependency overrides. Only an explicitly
// listed workspace member can inherit path dependencies.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    package: Option<Package>,
    lib: Option<Target>,
    #[serde(default)]
    bin: Vec<Target>,
    #[serde(default)]
    dependencies: BTreeMap<String, Dependency>,
    workspace: Option<Workspace>,
    profile: Option<BTreeMap<String, BTreeMap<String, bool>>>,
    lints: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    #[serde(default)]
    members: Vec<String>,
    resolver: Option<String>,
    package: Option<Defaults>,
    #[serde(default)]
    dependencies: BTreeMap<String, Local>,
}

impl Workspace {
    fn lists(&self, base: &Path, dir: &Path) -> bool {
        self.members.iter().any(|member| {
            if member == "." {
                dir == base
            } else {
                base.join(member) == dir
            }
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Defaults {
    edition: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    edition: Option<toml::Value>,
    build: Option<bool>,
    autobins: Option<bool>,
    autolib: Option<bool>,
    #[serde(rename = "version")]
    _version: Option<String>,
    #[serde(rename = "publish")]
    _publish: Option<bool>,
    #[serde(rename = "license")]
    _license: Option<String>,
    #[serde(rename = "license-file")]
    _license_file: Option<String>,
    #[serde(rename = "description")]
    _description: Option<String>,
    #[serde(rename = "authors")]
    _authors: Option<Vec<String>>,
    #[serde(rename = "repository")]
    _repository: Option<String>,
    #[serde(rename = "homepage")]
    _homepage: Option<String>,
    readme: Option<toml::Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    name: Option<String>,
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    path: String,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Dependency {
    Direct(Local),
    Inherited { workspace: bool },
}

fn parse(text: &str) -> Result<Manifest> {
    let manifest: Manifest = toml::from_str(text).map_err(|_| {
        invalid("expected conventional Cargo targets with literal path-only dependencies")
    })?;
    if let Some(readme) = manifest.package.as_ref().and_then(|p| p.readme.as_ref())
        && !readme.is_str()
        && !readme.is_bool()
    {
        return Err(invalid("expected a literal Cargo readme setting"));
    }
    if let Some(ws) = &manifest.workspace {
        if !matches!(ws.resolver.as_deref(), None | Some("1" | "2" | "3")) {
            return Err(invalid("unsupported workspace resolver"));
        }
        for member in &ws.members {
            if member != "." {
                relative(Path::new(member), "Cargo.toml")?;
            }
        }
    }
    // The only non-default settings emitted by our Rust projection.
    if manifest.profile.as_ref().is_some_and(|p| {
        p.len() != 1
            || !p.get("release").is_some_and(|release| {
                release.len() == 1 && release.get("overflow-checks") == Some(&true)
            })
    }) || manifest.lints.as_ref().is_some_and(|l| {
        l.len() != 1
            || !l.get("rust").is_some_and(|rust| {
                rust.len() == 1 && rust.get("unsafe_code").is_some_and(|s| s == "forbid")
            })
    }) {
        return Err(invalid("unsupported Cargo profile or lint settings"));
    }
    Ok(manifest)
}

fn relative(dir: &Path, file: &str) -> Result<String> {
    let path = dir.join(file);
    let name = path
        .to_str()
        .ok_or_else(|| invalid("nonportable workspace path"))?;
    anneal::validate_set(std::iter::once(name))
        .map_err(|_| invalid("expected a clean portable workspace-relative path"))?;
    Ok(name.into())
}

// Only leading '..' can refer to an ancestor already traversed from the
// workspace. Never simplify 'link/../sibling' past an unchecked component.
fn dependency(dir: &Path, path: &str) -> Result<PathBuf> {
    if path.len() > 1024 {
        return Err(invalid("oversized Cargo dependency path"));
    }
    let mut resolved = dir.to_owned();
    let mut descending = false;
    for part in path.split('/') {
        match part {
            "." if !descending => {}
            ".." if !descending && resolved.pop() => {}
            "" | "." | ".." => return Err(invalid("invalid or escaping Cargo dependency path")),
            _ => {
                anneal::validate_set(std::iter::once(part))
                    .map_err(|_| invalid("nonportable Cargo dependency path"))?;
                resolved.push(part);
                descending = true;
            }
        }
    }
    relative(&resolved, "Cargo.toml")?;
    Ok(resolved)
}

fn exists(workspace: &Path, dir: &Path, file: &str) -> Result<bool> {
    Ok(anneal::open(workspace, &relative(dir, file)?)
        .map_err(io)?
        .is_some())
}

fn reject_proof(workspace: &Path, dir: &Path) -> Result<()> {
    for name in ["request.json", "anneal/request.json"] {
        if exists(workspace, dir, name)? {
            return Err(invalid(
                "translate Anneal evidence with the single-package workflow",
            ));
        }
    }
    Ok(())
}

struct Location {
    package: String,
    name: String,
}

struct WorkspaceManifest {
    settings: Workspace,
    sha256: String,
}

#[derive(Default)]
struct Snapshot {
    nodes: BTreeMap<String, Node>,
    locations: BTreeMap<PathBuf, Location>,
    checked: BTreeSet<PathBuf>,
    manifests: BTreeMap<PathBuf, (Manifest, String)>,
    workspaces: BTreeMap<PathBuf, WorkspaceManifest>,
    #[cfg(unix)]
    identities: BTreeSet<(u64, u64)>,
    bytes: usize,
}

impl Snapshot {
    fn account(&mut self, text: &str) -> Result<()> {
        self.bytes = self.bytes.saturating_add(text.len());
        if self.bytes > MAX_BYTES {
            return Err(invalid("Cargo graph exceeds 96 MiB"));
        }
        Ok(())
    }

    fn manifest(&mut self, workspace: &Path, dir: &Path) -> Result<(Manifest, String)> {
        // Workspace overrides can affect a selected member even when its
        // own package manifest has no unusual keys. Cache each ancestor
        // once in case it is itself a dependency of the selected package.
        for parent in dir.ancestors() {
            if !self.checked.insert(parent.to_owned()) {
                break;
            }
            // .cargo is a fixed name, never a component from the manifest.
            let prefix = relative(parent, "Cargo.toml")?;
            let base = prefix.strip_suffix("Cargo.toml").expect("fixed suffix");
            for config in [".cargo/config", ".cargo/config.toml"] {
                if anneal::open(workspace, &format!("{base}{config}"))
                    .map_err(io)?
                    .is_some()
                {
                    return Err(invalid("Cargo configuration overrides are unsupported"));
                }
            }
            let Some(text) = input::optional(workspace, &prefix)? else {
                continue;
            };
            self.account(&text)?;
            let mut manifest = parse(&text)?;
            let sha256 = digest(&text);
            if let Some(ws) = manifest.workspace.take() {
                let mut names = BTreeSet::new();
                for (raw, local) in &ws.dependencies {
                    if !names.insert(rust_name(raw)?) {
                        return Err(invalid("workspace dependencies share a crate name"));
                    }
                    dependency(parent, &local.path)?;
                }
                // This copy outlives the package's own manifest, which can
                // be consumed before a dependent member is reached.
                self.workspaces.insert(
                    parent.to_owned(),
                    WorkspaceManifest {
                        settings: ws,
                        sha256: sha256.clone(),
                    },
                );
            }
            self.manifests.insert(parent.to_owned(), (manifest, sha256));
        }
        self.manifests
            .remove(dir)
            .ok_or_else(|| invalid("missing local dependency or package manifest"))
    }

    fn declaring_workspace(&self, dir: &Path) -> Result<(&Path, &WorkspaceManifest)> {
        dir.ancestors()
            .find_map(|path| self.workspaces.get_key_value(path))
            .map(|(base, ws)| (base.as_path(), ws))
            .ok_or_else(|| invalid("missing workspace for inherited settings"))
    }

    fn dependency_dir(&self, dir: &Path, raw: &str, desc: &Dependency) -> Result<PathBuf> {
        match desc {
            Dependency::Direct(local) => dependency(dir, &local.path),
            Dependency::Inherited { workspace: true } => {
                let (base, source) = self.declaring_workspace(dir)?;
                let ws = &source.settings;
                if !ws.lists(base, dir) {
                    return Err(invalid(
                        "inherited dependencies require an explicit workspace member",
                    ));
                }
                let local = ws.dependencies.get(raw).ok_or_else(|| {
                    invalid("missing workspace dependency with the exact package name")
                })?;
                dependency(base, &local.path)
            }
            Dependency::Inherited { workspace: false } => Err(invalid("expected workspace = true")),
        }
    }

    fn edition(&self, dir: &Path, package: &Package) -> Result<String> {
        let edition = match &package.edition {
            None => "2015",
            Some(toml::Value::String(value)) => value,
            Some(toml::Value::Table(setting))
                if setting.len() == 1
                    && setting.get("workspace").and_then(toml::Value::as_bool) == Some(true) =>
            {
                let (base, source) = self.declaring_workspace(dir)?;
                let ws = &source.settings;
                if dir != base && !ws.lists(base, dir) {
                    return Err(invalid(
                        "an inherited edition requires an explicit workspace member",
                    ));
                }
                &ws.package
                    .as_ref()
                    .ok_or_else(|| invalid("missing workspace.package.edition"))?
                    .edition
            }
            _ => return Err(invalid("invalid Cargo package edition")),
        };
        if !matches!(edition, "2015" | "2018" | "2021" | "2024") {
            return Err(invalid("unsupported Cargo edition"));
        }
        Ok(edition.to_owned())
    }

    fn target(
        &mut self,
        workspace: &Path,
        dir: &Path,
        manifest: &Manifest,
        package: &Package,
        lib_name: &str,
    ) -> Result<bool> {
        if package.build == Some(true) || exists(workspace, dir, "build.rs")? {
            return Err(invalid(
                "build scripts cannot be projected in a Cargo graph",
            ));
        }
        if manifest.bin.len() > 1 || exists(workspace, dir, "src/bin")? {
            return Err(invalid(
                "multiple Cargo targets require separate translation",
            ));
        }
        if exists(workspace, dir, "proofs")?
            || exists(workspace, dir, "formal/anneal/request.json")?
        {
            return Err(invalid(
                "translate proof trees with the single-package workflow",
            ));
        }
        reject_proof(workspace, dir)?;
        let mut found = None;
        for (path, target, auto, binary) in [
            (LIB, manifest.lib.as_ref(), package.autolib, false),
            (BIN, manifest.bin.first(), package.autobins, true),
        ] {
            let expected = if binary { &package.name } else { lib_name };
            if target.is_some_and(|t| {
                t.path.as_deref().is_some_and(|p| p != path)
                    || t.name.as_deref().is_some_and(|n| n != expected)
                    || (binary && t.name.is_none())
            }) {
                return Err(invalid(
                    "expected a conventional package-named Cargo target",
                ));
            }
            let Some(file) = anneal::open(workspace, &relative(dir, path)?).map_err(io)? else {
                if target.is_some() {
                    return Err(invalid("missing declared Cargo source"));
                }
                continue;
            };
            let metadata = file.metadata().map_err(io)?;
            if !metadata.is_file() || found.is_some() || (auto == Some(false) && target.is_none()) {
                return Err(invalid("ambiguous, disabled or non-regular Cargo target"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if !self.identities.insert((metadata.dev(), metadata.ino())) {
                    return Err(invalid("different packages share the same target source"));
                }
            }
            found = Some(binary);
        }
        found.ok_or_else(|| invalid("expected one src/lib.rs or src/main.rs"))
    }

    fn collect(
        &mut self,
        workspace: &Path,
        dir: &Path,
        expected: Option<&str>,
        rename: Option<&str>,
    ) -> Result<String> {
        if let Some(location) = self.locations.get(dir) {
            if !self.nodes.contains_key(&location.name) {
                return Err(invalid("cyclic Cargo path dependency"));
            }
            if Some(location.package.as_str()) != expected {
                return Err(invalid("multiple names for the same package"));
            }
            return Ok(location.name.clone());
        }
        if self.locations.len() >= MAX_PACKAGES {
            return Err(invalid("Cargo graph exceeds 32 dependencies"));
        }
        let (manifest, manifest_sha256) = self.manifest(workspace, dir)?;
        let package = manifest
            .package
            .as_ref()
            .ok_or_else(|| invalid("expected a Cargo package"))?;
        let default_name = rust_name(&package.name)?;
        if expected.is_some_and(|name| name != package.name) {
            return Err(invalid("dependency name differs from package name"));
        }
        let name = if let Some(name) = rename {
            crate_name(name)?;
            name
        } else {
            &default_name
        };
        if self.locations.values().any(|other| other.name == name) {
            return Err(invalid("different packages share a crate name"));
        }
        self.locations.insert(
            dir.to_owned(),
            Location {
                package: package.name.clone(),
                name: name.into(),
            },
        );
        let binary = self.target(workspace, dir, &manifest, package, &default_name)?;
        if binary && expected.is_some() {
            return Err(invalid("dependencies must be libraries"));
        }
        let edition = self.edition(dir, package)?;
        let inherits = matches!(&package.edition, Some(toml::Value::Table(_)))
            || manifest
                .dependencies
                .values()
                .any(|d| matches!(d, Dependency::Inherited { .. }));
        let workspace_manifest_sha256 = if inherits {
            let (_, source) = self.declaring_workspace(dir)?;
            Some(source.sha256.clone())
        } else {
            None
        };
        let root = relative(dir, if binary { BIN } else { LIB })?;
        let files = tree::read(workspace, Path::new(&root), Language::Rust)?;
        let mut folders = BTreeSet::new();
        let mut sources = BTreeMap::new();
        for (file, text) in files {
            self.account(&text)?;
            let parent = file.parent().expect("conventional source path");
            if folders.insert(parent.to_owned()) {
                reject_proof(workspace, parent)?;
            }
            let path = file
                .strip_prefix(dir)
                .map_err(|_| invalid("module escaped Cargo package"))?;
            sources.insert(path.to_owned(), text);
        }
        let mut deps = BTreeSet::new();
        for (child, desc) in &manifest.dependencies {
            rust_name(child)?;
            let child_dir = self.dependency_dir(dir, child, desc)?;
            deps.insert(self.collect(workspace, &child_dir, Some(child), None)?);
        }
        self.nodes.insert(
            name.into(),
            Node {
                binary,
                edition,
                sources,
                deps,
                manifest_sha256,
                workspace_manifest_sha256,
            },
        );
        Ok(name.into())
    }
}

pub(super) fn discover(input: &Path, workspace: &Path, rename: Option<&str>) -> Result<Graph> {
    let workspace = std::path::absolute(workspace).map_err(io)?;
    let input = std::path::absolute(input).map_err(io)?;
    let dir = input
        .strip_prefix(&workspace)
        .map_err(|_| invalid("Cargo target must be inside the supplied workspace"))?;
    let (dir, requested) = if dir.ends_with("Cargo.toml") {
        (dir.parent().expect("manifest path"), None)
    } else if dir.ends_with(LIB) || dir.ends_with(BIN) {
        (
            dir.parent().and_then(Path::parent).expect("source path"),
            Some(dir.ends_with(BIN)),
        )
    } else {
        (dir, None)
    };
    let mut snapshot = Snapshot::default();
    let root = snapshot.collect(&workspace, dir, None, rename)?;
    if requested.is_some_and(|binary| binary != snapshot.nodes[&root].binary) {
        return Err(invalid(
            "source file does not match the selected Cargo target",
        ));
    }
    let manifests = snapshot
        .locations
        .keys()
        .map(|dir| relative(dir, "Cargo.toml"))
        .collect::<Result<Vec<_>>>()?;
    anneal::validate_set(manifests.iter().map(String::as_str))
        .map_err(|_| invalid("ambiguous package paths in Cargo graph"))?;
    Ok(Graph {
        root,
        nodes: snapshot.nodes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write(root: &Path, path: &str, data: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn library(root: &Path, dir: &str, name: &str, extra: &str) {
        write(
            root,
            &format!("{dir}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nedition='2021'\n{extra}"),
        );
        write(
            root,
            &format!("{dir}/src/lib.rs"),
            "pub fn value() -> u8 { 4 }",
        );
    }

    #[test]
    fn generated_layout_reaches_shared_library_once_and_retains_module_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let main = r#"[package]
name = "app"
version = "0.1.0"
edition = "2024"
publish = false
autolib = false
autobins = false
[[bin]]
name = "app"
path = "src/main.rs"
[workspace]
[profile.release]
overflow-checks = true
[lints.rust]
unsafe_code = "forbid"
[dependencies]
west = {path = "deps/west"}
east = {path = "deps/east"}
"#;
        write(root, "Cargo.toml", main);
        write(root, "src/main.rs", "fn main() {}");
        for name in ["west", "east"] {
            library(
                root,
                &format!("deps/{name}"),
                name,
                "build = false\nautobins = false\n[lints.rust]\nunsafe_code = 'forbid'\n[dependencies]\ncommon={path='../common'}",
            );
        }
        library(root, "deps/common", "common", "");
        write(root, "deps/common/src/lib.rs", "mod detail;");
        write(root, "deps/common/src/detail.rs", "fn answer() -> u8 { 4 }");
        let graph = discover(root, root, Some("launch")).unwrap();
        assert_eq!(graph.root, "launch");
        assert_eq!(graph.nodes.len(), 4);
        assert!(graph.nodes["launch"].binary);
        assert_eq!(graph.nodes["launch"].manifest_sha256, digest(main));
        assert_eq!(
            graph.nodes["launch"].deps,
            BTreeSet::from(["east".into(), "west".into()])
        );
        assert_eq!(graph.nodes["east"].deps, BTreeSet::from(["common".into()]));
        assert_eq!(graph.nodes["west"].deps, graph.nodes["east"].deps);
        assert_eq!(graph.nodes["common"].edition, "2021");
        assert_eq!(
            graph.nodes["common"].sources[Path::new("src/detail.rs")],
            "fn answer() -> u8 { 4 }"
        );
        assert!(discover(&root.join(BIN), root, None).is_ok());
        assert!(discover(&root.join(LIB), root, None).is_err());
        assert!(discover(root, root, Some("west")).is_err());
        assert!(discover(root, root, Some("con")).is_err());
    }

    #[test]
    fn resolves_only_members_reachable_from_the_selected_package() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        write(
            root,
            "Cargo.toml",
            "[workspace]\nmembers=['kit','data','unrelated']\nresolver='2'",
        );
        library(root, "kit", "kit", "[dependencies.data]\npath='../data'");
        library(root, "data", "data", "[lib]\npath='src/lib.rs'");
        let graph = discover(&root.join("kit/Cargo.toml"), root, None).unwrap();
        assert_eq!(graph.nodes.len(), 2);
        assert_eq!(graph.root, "kit");
        write(
            root,
            "Cargo.toml",
            "[workspace]\n[patch.crates-io]\ndata={path='other'}",
        );
        assert!(discover(&root.join("kit"), root, None).is_err());
    }

    #[test]
    fn resolves_an_inherited_edition_only_for_explicit_members() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        library(root, ".", "helpers", "");
        write(
            root,
            "cli/Cargo.toml",
            r#"[package]
name = "cli"
version = "1.2.3"
license = "MIT"
description = "A tool"
readme = "README.md"
edition.workspace = true
[dependencies]
helpers = { path = ".." }
"#,
        );
        write(root, "cli/src/main.rs", "fn main() {}");
        let cli = root.join("cli");
        assert!(discover(&cli, root, None).is_err());
        for member in ["tools", "cli"] {
            library(
                root,
                ".",
                "helpers",
                &format!("[workspace]\nmembers=['{member}']\n[workspace.package]\nedition='2024'"),
            );
            let result = discover(&cli, root, None);
            if member == "tools" {
                assert!(result.is_err());
            } else {
                let graph = result.unwrap();
                assert_eq!(graph.nodes["cli"].edition, "2024");
                assert_eq!(graph.nodes["helpers"].edition, "2021");
                assert_eq!(
                    graph.nodes["cli"].workspace_manifest_sha256.as_ref(),
                    Some(&graph.nodes["helpers"].manifest_sha256)
                );
                assert!(graph.nodes["helpers"].workspace_manifest_sha256.is_none());
            }
        }
    }

    #[test]
    fn inherited_paths_use_the_declaring_workspace_and_crates_use_rust_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let base = root.join("project");
        let declaration = r#"[workspace]
members = ["apps/tool", "helper", "data"]
[workspace.package]
edition = "2024"
[workspace.dependencies]
color-data = { path = "data" }
"#;
        write(&base, "Cargo.toml", declaration);
        write(
            &base,
            "apps/tool/Cargo.toml",
            r#"[package]
name = "paint-tool"
edition.workspace = true
[[bin]]
name = "paint-tool"
path = "src/main.rs"
[dependencies]
color-data.workspace = true
paint-helper = { path = "../../helper" }
"#,
        );
        write(
            &base,
            "apps/tool/src/main.rs",
            "fn main() { let _ = color_data::value() + paint_helper::mix(); }",
        );
        library(
            &base,
            "helper",
            "paint-helper",
            "[dependencies]\ncolor-data = { workspace = true }",
        );
        write(
            &base,
            "helper/src/lib.rs",
            "pub fn mix() -> u8 { color_data::value() }",
        );
        library(&base, "data", "color-data", "[lib]\nname='color_data'");
        // A wrong base must not silently resolve to a different project.
        library(root, "data", "other", "");
        library(&base, "apps/tool/data", "another", "");
        let input = base.join("apps/tool");
        let graph = discover(&input, root, None).unwrap();
        assert_eq!(graph.root, "paint_tool");
        assert_eq!(graph.nodes.len(), 3);
        assert!(graph.nodes["paint_tool"].binary);
        assert_eq!(graph.nodes["paint_tool"].edition, "2024");
        for name in ["paint_tool", "paint_helper"] {
            let node = &graph.nodes[name];
            assert_eq!(node.workspace_manifest_sha256, Some(digest(declaration)));
            assert_ne!(node.manifest_sha256, digest(declaration));
        }
        assert!(
            graph.nodes["color_data"]
                .workspace_manifest_sha256
                .is_none()
        );
        assert_eq!(
            graph.nodes["paint_tool"].deps,
            BTreeSet::from(["color_data".into(), "paint_helper".into()])
        );
        assert_eq!(
            graph.nodes["paint_helper"].deps,
            BTreeSet::from(["color_data".into()])
        );
        assert!(graph.nodes["color_data"].deps.is_empty());
        assert!(discover(&input, root, Some("paint_helper")).is_err());
        assert!(discover(&input, root, Some("not-a-rust-name")).is_err());
    }

    #[test]
    fn inherited_settings_and_digest_survive_consuming_the_parent_package() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let parent = "[package]\nname='top'\n[workspace]\nmembers=['child','base']\n[workspace.dependencies]\nbase={path='base'}";
        write(root, "Cargo.toml", parent);
        write(root, "src/lib.rs", "");
        library(root, "base", "base", "");
        library(
            root,
            "child",
            "child",
            "[dependencies]\nbase.workspace=true",
        );
        let mut snapshot = Snapshot::default();
        snapshot.collect(root, Path::new(""), None, None).unwrap();
        write(root, "Cargo.toml", "changed after snapshot");
        snapshot
            .collect(root, Path::new("child"), None, None)
            .unwrap();
        assert_eq!(
            snapshot.nodes["child"].deps,
            BTreeSet::from(["base".into()])
        );
        assert_eq!(
            snapshot.nodes["child"].workspace_manifest_sha256,
            Some(digest(parent))
        );
        assert!(snapshot.nodes["top"].workspace_manifest_sha256.is_none());
    }

    #[test]
    fn every_edge_matches_the_raw_package_even_for_cached_or_colliding_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        library(root, "leaf", "color-data", "");
        library(root, "other", "color_data", "");
        for deps in [
            "color_data={path='../leaf'}",
            "color-data={path='../leaf'}\ncolor_data={path='../leaf'}",
            "color-data={path='../leaf'}\ncolor_data={path='../other'}",
        ] {
            library(root, "tool", "tool", &format!("[dependencies]\n{deps}"));
            assert!(discover(&root.join("tool"), root, None).is_err(), "{deps}");
        }
        for invalid in [
            "-tool",
            "tool/name",
            "big-Tool",
            "1-tool",
            "foo.bar",
            "proc-macro",
        ] {
            library(root, "tool", invalid, "");
            assert!(
                discover(&root.join("tool"), root, None).is_err(),
                "{invalid}"
            );
        }
        library(root, "tool", "paint-tool", "[lib]\nname='paint-tool'");
        assert!(discover(&root.join("tool"), root, None).is_err());
    }

    #[test]
    fn workspace_inheritance_rejects_nonmembers_overrides_and_ambiguous_names() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let cli = root.join("cli");
        let ws = "[workspace]\nmembers=['cli','data']\n[workspace.dependencies]\ncolor-data={path='data'}";
        let edge = "[dependencies]\ncolor-data={workspace=true}";
        library(root, "data", "color-data", "");
        library(root, "cli", "cli", edge);
        for bad in [
            ws.replace("'cli'", "'other'"),
            ws.replace("color-data", "color_data"),
            ws.replace("path='data'", "path='../data'"),
            ws.replace("path='data'", "path='data',features=[]"),
            ws.replace("path='data'", "path='data',package='color-data'"),
            ws.replace("path='data'", "workspace=true"),
            ws.replace("path='data'", "version='1'"),
            format!("{ws}\ncolor_data={{path='data'}}"),
            format!("{ws}\n[workspace.package]\nversion='1.0.0'"),
            format!("{ws}\n[patch.crates-io]"),
        ] {
            write(root, "Cargo.toml", &bad);
            assert!(discover(&cli, root, None).is_err(), "{bad}");
        }
        write(root, "Cargo.toml", ws);
        assert!(discover(&cli, root, None).is_ok());
        for setting in [
            "workspace=false",
            "workspace=true,features=[]",
            "workspace=true,optional=false",
            "workspace=true,path='../data'",
            "workspace=true,package='color-data'",
        ] {
            library(root, "cli", "cli", &edge.replace("workspace=true", setting));
            assert!(discover(&cli, root, None).is_err(), "{setting}");
        }
        library(
            root,
            "cli",
            "cli",
            &format!("{edge}\n[workspace]\nmembers=['.']\n[workspace.dependencies]"),
        );
        assert!(discover(&cli, root, None).is_err());
        library(root, "cli", "cli", "[workspace.dependencies]");
        assert!(discover(&cli, root, None).is_ok());
    }

    #[test]
    fn rejects_nonliteral_or_ambiguous_origins_and_targets() {
        for extra in [
            "build='run.rs'",
            "workspace='..'",
            "[features]\ndefault=[]",
            "[patch.crates-io]",
            "[replace]",
            "[workspace.unsupported]",
            "[target.'cfg(unix)'.dependencies]",
            "[build-dependencies]",
            "[dev-dependencies]",
            "[lib]\nproc-macro=true",
            "[lib]\nname='other'",
            "[lib]\npath='elsewhere.rs'",
            "[[bin]]\nname='app'",
            "[dependencies]\nleaf='1'",
            "[dependencies]\nleaf={path='../leaf',optional=true}",
            "[dependencies]\nleaf={path='../leaf',features=[]}",
            "[dependencies]\nleaf={path='../leaf',package='leaf'}",
            "[dependencies]\nleaf={git='https://invalid.invalid'}",
            "[dependencies]\nleaf={workspace=true}",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            library(root, "leaf", "leaf", "");
            library(root, "kit", "kit", extra);
            assert!(discover(&root.join("kit"), root, None).is_err(), "{extra}");
        }
    }

    #[test]
    fn rejects_path_escapes_cycle_aliases_and_excessive_depth() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for path in [
            "../../leaf",
            "/absolute",
            "sub/../../leaf",
            "sub//leaf",
            "../CON",
            "../leaf\\other",
            "x:y",
            "../.private",
            "../*/file",
        ] {
            assert!(dependency(Path::new("kit"), path).is_err(), "{path}");
        }
        library(root, "kit", "kit", "[dependencies]\nleaf={path='../leaf'}");
        library(root, "leaf", "leaf", "[dependencies]\nkit={path='../kit'}");
        assert!(
            discover(&root.join("kit"), root, None)
                .unwrap_err()
                .message
                .contains("cyclic")
        );
        library(root, "leaf", "other", "");
        assert!(discover(&root.join("kit"), root, None).is_err());
        library(root, "leaf", "lpt1", "");
        assert!(discover(&root.join("leaf"), root, None).is_err());
        assert!(discover(&root.join("leaf"), &root.join("kit"), None).is_err());
        for i in 0..MAX_PACKAGES {
            let name = format!("pkg{i}");
            let next = format!("pkg{}", i + 1);
            library(
                root,
                &name,
                &name,
                &format!("[dependencies]\n{next}={{path='../{next}'}}"),
            );
        }
        assert!(
            discover(&root.join("pkg0"), root, None)
                .unwrap_err()
                .message
                .contains("32 dependencies")
        );
    }

    #[test]
    fn refuses_hidden_build_inputs_and_existing_proofs() {
        for path in [
            "build.rs",
            "src/main.rs",
            "src/bin/extra.rs",
            ".cargo/config.toml",
            "proofs/case/request.json",
            "anneal/request.json",
            "request.json",
            "formal/anneal/request.json",
            "src/request.json",
            "src/anneal/request.json",
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            library(root, "pkg", "pkg", "");
            write(root, &format!("pkg/{path}"), "");
            assert!(discover(&root.join("pkg"), root, None).is_err(), "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_and_duplicate_physical_root_files() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        library(root, "kit", "kit", "[dependencies]\nleaf={path='../leaf'}");
        library(root, "real", "leaf", "");
        symlink(root.join("real"), root.join("leaf")).unwrap();
        assert!(discover(&root.join("kit"), root, None).is_err());
        library(root, "linked", "linked", "");
        write(root, "linked/src/lib.rs", "mod hidden;");
        symlink(
            root.join("real/src/lib.rs"),
            root.join("linked/src/hidden.rs"),
        )
        .unwrap();
        assert!(discover(&root.join("linked"), root, None).is_err());
        library(
            root,
            "both",
            "both",
            "[dependencies]\nleaf={path='../real'}",
        );
        fs::remove_file(root.join("both/src/lib.rs")).unwrap();
        fs::hard_link(root.join("real/src/lib.rs"), root.join("both/src/lib.rs")).unwrap();
        assert!(discover(&root.join("both"), root, None).is_err());
        symlink(root.join("missing"), root.join("real/anneal")).unwrap();
        assert!(discover(&root.join("real"), root, None).is_err());
    }
}
