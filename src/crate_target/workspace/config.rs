//! Interpret declared choices in a closed workspace. Never load a build
//! extension as code or inherit a host's Bazel flags.
use super::{Label, Result, bazel, digest, input, invalid, path};
use crate::anneal;
use serde::Serialize;
use std::{collections::BTreeMap, path::Path, rc::Rc};

const MACRO: &str = "bazel/choice.bzl";
// Audited macro reads the first entry when no --define override exists.
const MACRO_SHA: &str = "5279635294e687c24db2f956ac2356f15165fe6f9f8e65a40139331d5dbb4cd9";
const MAX_FILES: usize = 64;

#[derive(Debug, Default, Serialize)]
pub struct Selection {
    pub files_sha256: BTreeMap<String, String>,
    pub defaults: BTreeMap<String, String>,
    pub overrides: BTreeMap<String, String>,
    pub aliases: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub compatibility: BTreeMap<String, bool>,
    /// Processor of the source build. Rust still uses portable bodies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_processor: Option<String>,
}

impl Selection {
    pub(super) fn empty(&self) -> bool {
        self.files_sha256.is_empty()
    }
}

#[derive(Default)]
pub(super) struct Registry {
    files: BTreeMap<String, Rc<str>>,
    choices: BTreeMap<String, bazel::choice::Choices>,
    defines: BTreeMap<String, String>,
}

impl Registry {
    pub(super) fn with_defines(defines: &BTreeMap<String, String>) -> Result<Self> {
        if defines.len() > 256 || defines.iter().any(|(k, v)| k.len() > 255 || v.len() > 255) {
            return Err(invalid("too many or oversized workspace choices"));
        }
        Ok(Self {
            defines: defines.clone(),
            ..Self::default()
        })
    }

    pub(super) fn check_defines(&self) -> Result<()> {
        if self
            .defines
            .keys()
            .any(|k| !self.choices.values().any(|c| c.defaults.contains_key(k)))
        {
            return Err(invalid(
                "workspace choice was not declared by the selected graph",
            ));
        }
        Ok(())
    }

    // A package can supply the processor, several aliases and a shared
    // dependency. Pin one read per path across the entire translation.
    fn read(&mut self, root: &Path, file: &str) -> Result<Rc<str>> {
        if let Some(text) = self.files.get(file) {
            return Ok(text.clone());
        }
        if self.files.len() >= MAX_FILES {
            return Err(invalid("workspace exceeds 64 build or selection files"));
        }
        anneal::validate_set(self.files.keys().map(String::as_str).chain([file]))?;
        let text = input::optional(root, file)?
            .ok_or_else(|| invalid(format!("missing workspace file {file}")))?;
        let text = Rc::<str>::from(text);
        self.files.insert(file.into(), text.clone());
        Ok(text)
    }

    pub(super) fn build(&mut self, root: &Path, package: &str) -> Result<Rc<str>> {
        self.read(root, &path(package, "BUILD.bazel")?)
    }

    // Both the target and the allocator implementation are part of the
    // identity. A same-named project library takes the normal source path.
    pub(super) fn bump_library(
        &mut self,
        root: &Path,
        label: &Label,
        record: &mut Selection,
    ) -> Result<bool> {
        if label.package != "library/bump" || label.target != "bump" {
            return Ok(false);
        }
        let files = [
            (
                "library/bump/BUILD.bazel",
                "99a61ef1c6c9954ee3c694b514d0b4320a149f55d4096ea69481345f5ee6e318",
            ),
            (
                "library/bump/src/lib.rt",
                "62b53425c6c3700a6cb19faf36a941060684d08e9a854352fef53892b37c5f42",
            ),
        ];
        for (path, hash) in files {
            if digest(self.read(root, path)?.as_bytes()) != hash {
                return Ok(false);
            }
        }
        record
            .files_sha256
            .extend(files.map(|(p, h)| (p.into(), h.into())));
        Ok(true)
    }

    // The safe TLS adapters implement the declarations of the audited
    // system libraries. A project with its own access/os library must take
    // the ordinary source path even if it uses the same package name.
    pub(super) fn tls_library(
        &mut self,
        root: &Path,
        label: &Label,
        record: &mut Selection,
    ) -> Result<bool> {
        let access = match (label.package.as_str(), label.target.as_str()) {
            ("library/access", "access") => true,
            ("library/os", "os") => false,
            _ => return Ok(false),
        };
        let mut verified = BTreeMap::new();
        let mut files = vec![
            (
                "library/os/BUILD.bazel",
                "09da91c0e6ed4798e0ff904f80f398ee8954c73df8b99b2fee1c8bd0ff269dc7",
            ),
            (
                "library/os/src/lib.rt",
                "c558fcb784fb2999d97ad5348d4fb63fe0f3725a8bf1b59a3fee15da34662a56",
            ),
            (
                "library/os/src/thread_local.rt",
                "b51a8ee11582e7e25b7e4d4c656ce1294414537976ad9084dbb2da5c3c811cb9",
            ),
        ];
        if access {
            // A custom access target need not even have an os package.
            files.splice(
                ..0,
                [
                    (
                        "library/access/BUILD.bazel",
                        "0693b282dcc13e41a72415f50432f3b318be14f840949f5e7b5c3ad399770cc4",
                    ),
                    (
                        "library/access/src/lib.rt",
                        "3df4e0f34b825dc38c277b53aca25e3223d4bbb380ae344aab92e47cf36cffe5",
                    ),
                ],
            );
        }
        for (file, expected) in files {
            let actual = digest(self.read(root, file)?.as_bytes());
            if actual != expected {
                return Ok(false);
            }
            verified.insert(file.into(), actual);
        }
        record.files_sha256.extend(verified);
        Ok(true)
    }

    fn settings(
        &mut self,
        root: &Path,
        package: &str,
        record: &mut Selection,
    ) -> Result<&bazel::choice::Choices> {
        if !self.choices.contains_key(package) {
            let rule = self.read(root, MACRO)?;
            if digest(rule.as_bytes()) != MACRO_SHA {
                return Err(invalid(
                    "unknown choice macro, cannot establish its defaults",
                ));
            }
            let parsed = bazel::choice::parse(&self.build(root, package)?, &self.defines)?;
            self.choices.insert(package.into(), parsed);
        }
        let choices = &self.choices[package];
        let filename = path(package, "BUILD.bazel")?;
        record
            .files_sha256
            .entry(filename.clone())
            .or_insert_with(|| digest(self.files[&filename].as_bytes()));
        record.files_sha256.insert(MACRO.into(), MACRO_SHA.into());
        for (name, value) in &choices.defaults {
            if let Some(selected) = self.defines.get(name) {
                record
                    .overrides
                    .insert(format!("//{package}:{name}"), selected.clone());
            }
            record
                .defaults
                .insert(format!("//{package}:{name}"), value.clone());
        }
        Ok(choices)
    }

    pub(super) fn resolve(
        &mut self,
        root: &Path,
        label: Label,
        record: &mut Selection,
    ) -> Result<Label> {
        if !bazel::declares_choices(&self.build(root, &label.package)?)? {
            return Ok(label);
        }
        let choices = self.settings(root, &label.package, record)?;
        let target = Label::parse(
            choices
                .aliases
                .get(&label.target)
                .ok_or_else(|| invalid("unresolved workspace alias"))?,
        )?;
        if target.target != label.target || target.system() || target.package == label.package {
            return Err(invalid("choice alias must preserve a local library name"));
        }
        record.aliases.insert(label.display(), target.display());
        Ok(target)
    }

    pub(super) fn compatible(
        &mut self,
        root: &Path,
        constraint: &bazel::Compatibility,
        record: &mut Selection,
    ) -> Result<()> {
        let label = Label::parse(&constraint.condition)?;
        let settings = self.settings(root, &label.package, record)?;
        let matched = *settings
            .conditions
            .get(&label.target)
            .ok_or_else(|| invalid("unknown target compatibility condition"))?;
        if matched != constraint.requires_match {
            return Err(invalid(
                "target incompatible with selected workspace choices",
            ));
        }
        record.compatibility.insert(label.display(), matched);
        Ok(())
    }

    pub(super) fn processor(
        &mut self,
        root: &Path,
        binding: &str,
        record: &mut Selection,
    ) -> Result<()> {
        let label = Label::parse(binding)?;
        if label.target != "processor.bzl" {
            return Err(invalid("unsupported processor file"));
        }
        let file = path(&label.package, "processor.bzl")?;
        let source = self.read(root, &file)?;
        let mut branches = bazel::processors(&source)?;
        let default = branches
            .remove("//conditions:default")
            .expect("checked by parser");
        let choices = self.settings(root, &label.package, record)?;
        let mut active = None;
        for (key, value) in branches {
            let condition = Label::parse(&key)?;
            if condition.package != label.package || condition.display() != key {
                return Err(invalid("expected a local absolute processor condition"));
            }
            if *choices
                .conditions
                .get(&condition.target)
                .ok_or_else(|| invalid("unknown processor condition"))?
                && active.replace((condition.target, value)).is_some()
            {
                return Err(invalid("multiple active processor settings"));
            }
        }
        // A nonempty processor selects machine code in a proved Rattle build.
        // Only a matching explicit choice can opt into a portable projection
        // of that configuration. The reverse parser independently requires
        // a real body for every asm fn, including functions in dependencies.
        match active {
            Some((_, cpu)) if cpu.is_empty() => {}
            None if default.is_empty() => {}
            Some((condition, cpu))
                if choices.explicit_conditions.contains(&condition)
                    && matches!(cpu.as_str(), "x86-64-v3" | "x86-64-v4+vbmi2+vnni+vpopcntdq") =>
            {
                record.reference_processor = Some(cpu);
            }
            _ => {
                return Err(invalid(
                    "nonportable processor requires an explicit supported workspace choice",
                ));
            }
        }
        record.files_sha256.insert(file, digest(source.as_bytes()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const BUILD: &str = r#"load("//bazel:choice.bzl","choice")
choice(name="color", values=["gray","white"])
config_setting(name="bright",flag_values={":color":"white"})
alias(name="paint",actual=select({":bright":"//snow:paint","//conditions:default":"//slate:paint"}))
"#;
    const BRANCHES: &str = r#""""Portable default."""
PROCESSOR = select({"//colors:bright":"wide", "//conditions:default":""})
"#;

    fn fixture() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("colors")).unwrap();
        fs::write(tmp.path().join("colors/BUILD.bazel"), BUILD).unwrap();
        fs::write(tmp.path().join("colors/processor.bzl"), BRANCHES).unwrap();
        tmp
    }

    // Keep the third-party extension out of fixtures. Seed the private cache
    // at the boundary immediately after its digest check.
    fn cached(root: &Path) -> Registry {
        let mut r = Registry::default();
        let parsed =
            bazel::choice::parse(&r.build(root, "colors").unwrap(), &BTreeMap::new()).unwrap();
        r.choices.insert("colors".into(), parsed);
        r
    }

    #[test]
    fn retains_defaults_selected_alias_and_original_input_digests() {
        let tmp = fixture();
        let root = tmp.path();
        let mut r = cached(root);
        let mut selection = Selection::default();
        let alias = Label::parse("//colors:paint").unwrap();
        fs::write(root.join("colors/BUILD.bazel"), "changed").unwrap();
        assert_eq!(
            r.resolve(root, alias, &mut selection).unwrap().display(),
            "//slate:paint"
        );
        r.processor(root, "//colors:processor.bzl", &mut selection)
            .unwrap();
        assert_eq!(selection.defaults["//colors:color"], "gray");
        assert_eq!(selection.aliases["//colors:paint"], "//slate:paint");
        assert_eq!(selection.files_sha256["colors/BUILD.bazel"], digest(BUILD));
        assert_eq!(
            selection.files_sha256["colors/processor.bzl"],
            digest(BRANCHES)
        );
        assert_eq!(selection.files_sha256[MACRO], MACRO_SHA);
    }

    #[test]
    fn incompatible_target_is_never_substituted() {
        let tmp = fixture();
        let root = tmp.path();
        let mut r = cached(root);
        let mut selection = Selection::default();
        let mut c = bazel::Compatibility {
            condition: "//colors:bright".into(),
            requires_match: true,
        };
        assert!(r.compatible(root, &c, &mut selection).is_err());
        c.requires_match = false;
        r.compatible(root, &c, &mut selection).unwrap();
        assert!(!selection.compatibility["//colors:bright"]);
        c.condition = "//colors:absent".into();
        assert!(r.compatible(root, &c, &mut selection).is_err());
    }

    #[test]
    fn rejects_missing_or_modified_choice_implementation() {
        let tmp = fixture();
        let root = tmp.path();
        let alias = Label::parse("//colors:paint").unwrap();
        assert!(
            Registry::default()
                .resolve(root, alias.clone(), &mut Selection::default())
                .is_err()
        );
        fs::create_dir(root.join("bazel")).unwrap();
        fs::write(root.join(MACRO), "# alternate semantics").unwrap();
        let err = Registry::default()
            .resolve(root, alias, &mut Selection::default())
            .unwrap_err();
        assert!(err.message.contains("unknown choice macro"));
    }

    #[test]
    fn a_known_processor_requires_an_explicit_matching_choice() {
        let tmp = fixture();
        let root = tmp.path();
        let source = BRANCHES.replace("wide", "x86-64-v3");
        fs::write(root.join("colors/processor.bzl"), &source).unwrap();
        let mut r = cached(root);
        let mut selection = Selection::default();
        let binding = "//colors:processor.bzl";
        // First make the processor branch the implicit default.
        let changed = BUILD.replace("\"gray\",\"white\"", "\"white\",\"gray\"");
        fs::write(root.join("colors/BUILD.bazel"), &changed).unwrap();
        assert!(
            cached(root)
                .processor(root, binding, &mut selection)
                .is_err()
        );
        let defines = BTreeMap::from([("color".to_owned(), "white".to_owned())]);
        let choices = bazel::choice::parse(BUILD, &defines).unwrap();
        r.defines = defines;
        r.choices.insert("colors".into(), choices);
        r.processor(root, binding, &mut selection).unwrap();
        assert_eq!(selection.reference_processor.as_deref(), Some("x86-64-v3"));
        assert_eq!(selection.overrides["//colors:color"], "white");
        fs::write(root.join("colors/processor.bzl"), BRANCHES).unwrap();
        let mut unsupported = cached(root);
        unsupported.choices.insert(
            "colors".into(),
            bazel::choice::parse(&changed, &r.defines).unwrap(),
        );
        assert!(
            unsupported
                .processor(root, binding, &mut Selection::default())
                .is_err()
        );
    }

    #[test]
    fn rejects_nonportable_unknown_and_computed_processor_selections() {
        let tmp = fixture();
        let root = tmp.path();
        for source in [
            BRANCHES.replace("default\":\"\"", "default\":\"cpu\""),
            BRANCHES.replace("bright", "dim"),
            BRANCHES.replace("colors", "other"),
            BRANCHES.replace("select", "select_other"),
            BRANCHES.replace("//conditions:default", "//colors:bright"),
            BRANCHES.replace("//conditions:default", "//colors:another"),
            format!("{BRANCHES}\nrun()"),
        ] {
            fs::write(root.join("colors/processor.bzl"), &source).unwrap();
            assert!(
                cached(root)
                    .processor(root, "//colors:processor.bzl", &mut Selection::default())
                    .is_err(),
                "{source}"
            );
        }
    }
}
