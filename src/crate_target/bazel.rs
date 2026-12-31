//! Read a small declarative subset of BUILD.bazel. There is deliberately no
//! expression evaluator, file loading, or fallback for unrecognized syntax.
use crate::{Diagnostic, Result, package::valid_name};
use std::collections::{BTreeMap, BTreeSet};

pub(super) mod choice;
mod harness;

#[derive(Debug, Default)]
pub(super) struct Rule {
    pub(super) name: String,
    /// Local C definitions are data for the checked workspace translator.
    pub(super) c_sources: BTreeSet<String>,
    c_edges: Vec<String>,
    pub(super) deps: Vec<Dependency>,
    pub(super) root: Option<String>,
    pub(super) edition: Option<String>,
    pub(super) processor: Option<String>,
    pub(super) compatibility: Option<Compatibility>,
    test_data: BTreeSet<String>,
    pub(super) omitted_fixtures: BTreeSet<String>,
    flavor: Option<Flavor>,
}

#[derive(Debug, PartialEq)]
enum Flavor {
    Base,
    Optimized,
    Baseline,
}

impl Rule {
    // A group of otherwise identical rattle_binary declarations may select
    // the unoptimized declaration. Reject unrelated or mixed-source groups.
    fn variant_of(&self, base: &Self) -> bool {
        let suffix = match self.flavor {
            Some(Flavor::Optimized) => ".o3",
            Some(Flavor::Baseline) => ".baseline",
            _ => return false,
        };
        base.flavor == Some(Flavor::Base)
            && self.name.strip_suffix(suffix) == Some(&base.name)
            && self.root == base.root
            && self.edition == base.edition
            && self.deps == base.deps
            && self.c_edges == base.c_edges
    }
}

#[derive(Debug)]
pub(super) struct Compatibility {
    pub(super) condition: String,
    pub(super) requires_match: bool,
}

#[derive(Debug, PartialEq)]
pub(super) enum Dependency {
    Literal(String),
    Portable {
        child: String,
        parent: Option<String>,
    },
}

/// The Cargo graph has validated both names. Only the package prefix varies
/// when the generated tree is installed under a different Rattle package.
pub(super) fn portable_label(child: &str, parent: Option<&str>) -> String {
    let path = format!("//%sdeps/{child}:{child}");
    match parent {
        None => format!(r#"{path:?} % (package_name() + "/").lstrip("/")"#),
        Some(name) => {
            let suffix = format!("deps/{name}");
            format!("{path:?} % package_name().removesuffix({suffix:?})")
        }
    }
}

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ITEMS: usize = 256;

struct Reader<'a> {
    text: &'a str,
    rest: &'a str,
}

impl<'a> Reader<'a> {
    fn start(&mut self) -> Result<Option<&'a str>> {
        self.trivia();
        if self.rest.is_empty() {
            return Ok(None);
        }
        let start = self.text.len() - self.rest.len();
        if start != 0 && self.text.as_bytes()[start - 1] != b'\n' {
            return Err(self.error("expected one top-level declaration per line"));
        }
        let kind = self.word()?;
        self.rest = self
            .rest
            .trim_start_matches([' ', '\t'])
            .strip_prefix('(')
            .ok_or_else(|| self.error("expected a direct BUILD.bazel call"))?;
        Ok(Some(kind))
    }

    fn error(&self, message: &str) -> Diagnostic {
        Diagnostic::at(
            "crate-bazel",
            message,
            self.text,
            self.text.len() - self.rest.len(),
        )
    }

    fn trivia(&mut self) {
        loop {
            self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
            if !self.rest.starts_with('#') {
                return;
            }
            self.rest = self.rest.split_once('\n').map_or("", |(_, after)| after);
        }
    }

    fn eat(&mut self, mark: char) -> bool {
        self.trivia();
        if let Some(after) = self.rest.strip_prefix(mark) {
            self.rest = after;
            true
        } else {
            false
        }
    }

    fn require(&mut self, mark: char) -> Result<()> {
        if self.eat(mark) {
            Ok(())
        } else {
            Err(self.error("expected a literal BUILD.bazel declaration"))
        }
    }

    fn word(&mut self) -> Result<&'a str> {
        self.trivia();
        let n = self
            .rest
            .bytes()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
            .count();
        if n == 0 {
            return Err(self.error("expected a BUILD.bazel identifier or literal"));
        }
        let (word, rest) = self.rest.split_at(n);
        self.rest = rest;
        Ok(word)
    }

    fn string(&mut self) -> Result<&'a str> {
        self.trivia();
        let Some(quote @ ('\'' | '"')) = self.rest.chars().next() else {
            return Err(self.error("expected a plain quoted string"));
        };
        let Some((value, rest)) = self.rest[1..].split_once(quote) else {
            return Err(self.error("unterminated BUILD.bazel string"));
        };
        if value.contains('\\') || value.contains(char::is_control) {
            return Err(self.error("escaped and multiline BUILD.bazel strings are unsupported"));
        }
        self.rest = rest;
        Ok(value)
    }

    // Only the caller chooses an element parser. Nesting depth is fixed even
    // for malformed input. Permit one trailing comma, as in buildifier output.
    fn items(&mut self, end: char, mut read: impl FnMut(&mut Self) -> Result<()>) -> Result<()> {
        let mut count = 0;
        while !self.eat(end) {
            if count == MAX_ITEMS {
                return Err(self.error("too many BUILD.bazel items"));
            }
            read(self)?;
            count += 1;
            if !self.eat(',') {
                return self.require(end);
            }
        }
        Ok(())
    }

    fn strings(&mut self) -> Result<Vec<String>> {
        self.require('[')?;
        let mut values = Vec::new();
        self.items(']', |s| {
            values.push(s.string()?.to_owned());
            Ok(())
        })?;
        Ok(values)
    }

    // Recognize only the spelling produced above. Never substitute into an
    // input format string or accept a general Starlark call.
    fn dependency(&mut self) -> Result<Dependency> {
        let start = self.rest;
        let literal = self.string()?;
        if !literal.contains('%') {
            return Ok(Dependency::Literal(literal.to_owned()));
        }
        let invalid = || Diagnostic::new("crate-bazel", "unsupported portable dependency label");
        let (child, _) = literal
            .strip_prefix("//%sdeps/")
            .and_then(|s| s.split_once(':'))
            .ok_or_else(invalid)?;
        valid_name(child)?;
        let parent = if let Some(rest) = self.rest.strip_prefix(" % package_name().removesuffix(") {
            self.rest = rest;
            let name = self.string()?.strip_prefix("deps/").ok_or_else(invalid)?;
            valid_name(name)?;
            Some(name.to_owned())
        } else {
            None
        };
        self.rest = start
            .strip_prefix(&portable_label(child, parent.as_deref()))
            .ok_or_else(invalid)?;
        Ok(Dependency::Portable {
            child: child.to_owned(),
            parent,
        })
    }

    // Test harnesses may generate plain input and expected output files.
    // Never open the files, retain the command, or treat a generator as a
    // library. The caller requires the complete output set to belong to the
    // selected program's literal test data.
    fn fixture(
        &mut self,
        names: &mut BTreeSet<String>,
        generated: &mut BTreeSet<String>,
    ) -> Result<()> {
        let mut keys = BTreeSet::new();
        let mut files = Vec::new();
        self.items(')', |s| {
            let key = s.word()?;
            if !keys.insert(key) {
                return Err(s.error("duplicate fixture attribute"));
            }
            s.require('=')?;
            match key {
                "name" => files.push(s.string()?.to_owned()),
                "outs" => {
                    let outputs = s.strings()?;
                    if outputs.is_empty() || outputs.len() > 2 {
                        return Err(s.error("expected a test input or output fixture"));
                    }
                    generated.extend(outputs.iter().cloned());
                    files.extend(outputs);
                }
                "cmd" => {
                    s.trivia();
                    let (body, rest) = s
                        .rest
                        .strip_prefix("r\"\"\"")
                        .and_then(|v| v.split_once("\"\"\""))
                        .ok_or_else(|| s.error("expected a single raw fixture string"))?;
                    if body.trim().is_empty() || body.ends_with('\\') || body.contains("\\\"") {
                        return Err(s.error("empty or ambiguous fixture string"));
                    }
                    s.rest = rest;
                }
                _ => return Err(s.error("unsupported fixture attribute")),
            }
            Ok(())
        })?;
        if keys.len() != 3 {
            return Err(self.error("incomplete test fixture declaration"));
        }
        for file in files {
            if !simple_name(&file)
                || file.contains('.')
                || file.eq_ignore_ascii_case("BUILD")
                || names.len() == MAX_ITEMS
                || !names.insert(file)
            {
                return Err(self.error("invalid or duplicate test fixture name"));
            }
        }
        Ok(())
    }

    fn compatibility(&mut self) -> Result<Compatibility> {
        if self.word()? != "select" {
            return Err(self.error("expected a conditional target constraint"));
        }
        self.require('(')?;
        self.require('{')?;
        let mut branches = BTreeMap::new();
        self.items('}', |r| {
            let label = r.string()?;
            r.require(':')?;
            let compatible = match r.strings()?.as_slice() {
                [] => true,
                [one] if one == "@platforms//:incompatible" => false,
                _ => return Err(r.error("unsupported target constraint")),
            };
            if branches.insert(label, compatible).is_some() {
                return Err(r.error("duplicate target constraint"));
            }
            Ok(())
        })?;
        self.eat(',');
        self.require(')')?;
        let default = branches.remove("//conditions:default");
        if branches.len() != 1 {
            return Err(self.error("expected a single target condition and default"));
        }
        let (condition, requires_match) = branches.pop_first().expect("single branch");
        if default != Some(!requires_match)
            || !condition.starts_with("//")
            || !condition.contains(':')
        {
            return Err(self.error("expected distinct compatible and incompatible cases"));
        }
        Ok(Compatibility {
            condition: condition.to_owned(),
            requires_match,
        })
    }

    fn dictionary(&mut self) -> Result<BTreeMap<String, String>> {
        self.require('{')?;
        let mut entries = BTreeMap::new();
        self.items('}', |s| {
            let key = s.string()?;
            s.require(':')?;
            if entries
                .insert(key.to_owned(), s.string()?.to_owned())
                .is_some()
            {
                return Err(s.error("duplicate BUILD.bazel dictionary key"));
            }
            Ok(())
        })?;
        Ok(entries)
    }

    fn load(&mut self, bindings: &mut BTreeMap<&'a str, &'a str>) -> Result<()> {
        let path = self.string()?;
        self.require(',')?;
        let previous = bindings.len();
        self.items(')', |s| {
            let rule = s.string()?;
            let processor =
                rule == "PROCESSOR" && path.starts_with("//") && path.ends_with(":processor.bzl");
            if (!processor
                && !matches!(
                    (path, rule),
                    (
                        "//bazel:rules.bzl",
                        "rattle_library" | "rattle_binary" | "rattle_test"
                    ) | (
                        "//tests:defs.bzl",
                        "program_test" | "errors_test" | "verdict_test" | "PANICKED"
                    ) | ("//bazel:proofs.bzl", "rattle_logic")
                        | ("@rules_shell//shell:sh_test.bzl", "sh_test")
                        | ("@rules_cc//cc:cc_library.bzl", "cc_library")
                ))
                || bindings.insert(rule, path).is_some()
            {
                return Err(s.error("unsupported or repeated BUILD.bazel load binding"));
            }
            Ok(())
        })?;
        if bindings.len() == previous {
            return Err(self.error("empty BUILD.bazel load"));
        }
        Ok(())
    }

    fn rule(
        &mut self,
        kind: &str,
        binary: Option<bool>,
        bindings: &BTreeMap<&str, &str>,
    ) -> Result<Rule> {
        let mut rule = Rule::default();
        let mut keys = BTreeSet::new();
        let mut flags = BTreeMap::new();
        self.items(')', |s| {
            let key = s.word()?;
            if !keys.insert(key) {
                return Err(s.error("duplicate BUILD.bazel attribute"));
            }
            s.require('=')?;
            match key {
                "name" => rule.name = s.string()?.to_owned(),
                "srcs" if kind == "cc_library" => {
                    let files = s.strings()?;
                    if files.is_empty()
                        || files.iter().any(|f| !simple_name(f) || !f.ends_with(".c"))
                    {
                        return Err(s.error("expected local C source filenames"));
                    }
                    for file in files {
                        if !rule.c_sources.insert(file) {
                            return Err(s.error("duplicate C source"));
                        }
                    }
                }
                "cc_deps" if kind == "rattle_library" => rule.c_edges = s.strings()?,
                "cc_deps" if binary.is_some() => s.empty_foreign_edges()?,
                "fallback" | "o3" | "baseline" | "whole_program" if kind == "rattle_binary" => {
                    let value = s.word()?;
                    if !matches!(value, "True" | "False") {
                        return Err(s.error("expected a literal optimization flag"));
                    }
                    flags.insert(key, value);
                }
                "input" | "output" if kind == "program_test" => {
                    rule.test_data.insert(s.string()?.into());
                }
                "status" if kind == "program_test" => {
                    // This imported test expectation never controls the crate's
                    // inputs. Recognize it without resolving or calling it.
                    let value = s.word()?;
                    if !(value == "PANICKED" && bindings.contains_key(value))
                        && !value.parse::<u8>().is_ok_and(|v| v.to_string() == value)
                    {
                        return Err(s.error("expected a literal or imported program exit status"));
                    }
                }
                "target_compatible_with" if matches!(kind, "rattle_library" | "rattle_binary") => {
                    rule.compatibility = Some(s.compatibility()?);
                }
                "processor" if matches!(kind, "rattle_library" | "rattle_binary") => {
                    if s.word()? != "PROCESSOR" {
                        return Err(s.error("expected an imported processor selection"));
                    }
                    rule.processor = Some(
                        bindings
                            .get("PROCESSOR")
                            .ok_or_else(|| s.error("missing processor load"))?
                            .to_string(),
                    );
                }
                "deps" if binary.is_some() => {
                    s.require('[')?;
                    s.items(']', |s| {
                        rule.deps.push(s.dependency()?);
                        Ok(())
                    })?;
                }
                "root" if binary.is_some() => {
                    let root = s.string()?;
                    if !matches!(
                        (binary, root),
                        (Some(true), "src/main.rt" | "src/main.rs")
                            | (Some(false), "src/lib.rt" | "src/lib.rs")
                    ) {
                        return Err(s.error("expected the conventional Rattle crate root"));
                    }
                    rule.root = Some(root.to_owned());
                }
                "crate_edition" if binary.is_some() => {
                    let year = s.string()?;
                    if !matches!(year, "2015" | "2018" | "2021" | "2024") {
                        return Err(s.error("unsupported Rattle crate edition"));
                    }
                    rule.edition = Some(year.to_owned());
                }
                _ => s.metadata(kind, key)?,
            }
            Ok(())
        })?;
        if !simple_name(&rule.name) {
            return Err(self.error("missing or unsupported BUILD.bazel target name"));
        }
        if kind == "cc_library" && !keys.contains("srcs") {
            return Err(self.error("missing local C source filenames"));
        }
        if kind == "rattle_binary"
            && keys.iter().all(|k| {
                matches!(*k, "name" | "deps" | "root" | "crate_edition") || flags.contains_key(k)
            })
        {
            rule.flavor = match flags.into_iter().collect::<Vec<_>>().as_slice() {
                [] | [("fallback", "False")] => Some(Flavor::Base),
                [("o3", "True"), ("whole_program", "True")] => Some(Flavor::Optimized),
                [("baseline", "True")] => Some(Flavor::Baseline),
                _ => None,
            };
        }
        if kind == "rattle_test" && !keys.contains("crate") {
            return Err(self.error("missing test harness crate"));
        }
        if rule
            .deps
            .iter()
            .any(|dep| matches!(dep, Dependency::Portable { .. }))
        {
            valid_name(&rule.name)?;
        }
        for dep in &rule.deps {
            if let Dependency::Portable {
                parent: Some(name), ..
            } = dep
                && name != &rule.name
            {
                return Err(self.error("portable label suffix must name the declaring target"));
            }
        }
        Ok(rule)
    }

    // These fields never supply the selected crate's source or Rust dependencies.
    // In particular, separate proof libraries and test drivers are not Cargo inputs.
    fn metadata(&mut self, kind: &str, key: &str) -> Result<()> {
        match (kind, key) {
            (_, "tags" | "visibility")
            | ("rattle_library" | "rattle_binary" | "program_test", "axioms" | "unproved")
            | ("program_test", "arguments" | "ulimits")
            | ("sh_test", "srcs" | "data" | "args")
            | ("errors_test", "deps") => {
                self.strings()?;
            }
            ("rattle_library" | "rattle_binary" | "program_test", "logic")
            | ("program_test", "signal")
            | ("errors_test", "src" | "expected" | "size")
            | ("sh_test" | "rattle_test", "size")
            | ("verdict_test", "program") => {
                self.string()?;
            }
            ("rattle_logic", "libraries") | ("program_test", "variables") => {
                self.dictionary()?;
            }
            ("rattle_test", "crate") => {
                if !self.string()?.strip_prefix(':').is_some_and(simple_name) {
                    return Err(self.error("expected a local test harness crate"));
                }
            }
            ("rattle_library", "needs_type_depth") => {
                let n = self.word()?;
                if !n.parse::<u8>().is_ok_and(|v| v.to_string() == n) {
                    return Err(self.error("expected a literal proof type depth"));
                }
            }
            ("program_test", "optimize_too" | "interpret" | "loopback")
            | ("rattle_library", "sliced")
            | ("program_test", "baseline" | "o3" | "fallback" | "whole_program")
            | (
                "rattle_library" | "rattle_binary" | "program_test",
                "proved" | "proves_on_build" | "const_eval",
            ) => {
                if !matches!(self.word()?, "True" | "False") {
                    return Err(self.error("expected a literal BUILD.bazel boolean"));
                }
            }
            _ => return Err(self.error("unsupported BUILD.bazel attribute")),
        }
        Ok(())
    }
}

fn simple_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn reader(source: &str) -> Result<Reader<'_>> {
    if source.len() > MAX_BYTES || source.split("\r\n").any(|part| part.contains(['\r', '\0'])) {
        return Err(Diagnostic::new(
            "crate-bazel",
            "oversized or invalid BUILD.bazel",
        ));
    }
    Ok(Reader {
        text: source,
        rest: source,
    })
}

pub(super) fn declares_choices(source: &str) -> Result<bool> {
    let mut r = reader(source)?;
    Ok(r.start()? == Some("load") && r.string()? == "//bazel:choice.bzl")
}

/// Read a single data assignment, never evaluate a .bzl module.
pub(super) fn processors(source: &str) -> Result<BTreeMap<String, String>> {
    let mut r = reader(source)?;
    r.trivia();
    if let Some(doc) = r.rest.strip_prefix("\"\"\"") {
        let (body, rest) = doc
            .split_once("\"\"\"")
            .ok_or_else(|| r.error("unterminated processor documentation"))?;
        if body.contains('\\') || !rest.starts_with(['\r', '\n']) {
            return Err(r.error("expected a plain processor docstring"));
        }
        r.rest = rest;
        r.trivia();
    }
    let start = source.len() - r.rest.len();
    if (start != 0 && source.as_bytes()[start - 1] != b'\n') || r.word()? != "PROCESSOR" {
        return Err(r.error("expected a PROCESSOR assignment"));
    }
    r.require('=')?;
    if r.word()? != "select" {
        return Err(r.error("expected a processor select"));
    }
    r.require('(')?;
    let entries = r.dictionary()?;
    r.eat(',');
    r.require(')')?;
    r.trivia();
    if !r.rest.is_empty() || !entries.contains_key("//conditions:default") {
        return Err(r.error("expected one literal processor selection with a default"));
    }
    Ok(entries)
}

pub(super) fn select(source: &str, target: Option<&str>, binary: bool) -> Result<Rule> {
    let mut reader = reader(source)?;
    let mut bindings = BTreeMap::new();
    let mut names = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut c_libraries = BTreeMap::new();
    let mut exported = BTreeSet::new();
    let mut image = None;
    let mut harness = false;
    let mut fixtures = BTreeSet::new();
    loop {
        reader.trivia();
        let offset = source.len() - reader.rest.len();
        let top = offset == 0 || source.as_bytes()[offset - 1] == b'\n';
        if top && !harness && bindings.contains_key("sh_test") && reader.assignment() {
            let name = reader.harness()?;
            if names.is_empty() || names.len() == MAX_ITEMS || !names.insert(name.to_owned()) {
                return Err(reader.error("unexpected or duplicate shell test"));
            }
            harness = true;
            continue;
        }
        if top && reader.rest.starts_with('[') && bindings.contains_key("program_test") {
            let mut pair = reader.pair()?;
            let optimized = format!("{}.o3", pair.name);
            if image.is_some()
                || names.len() > MAX_ITEMS - 3
                || !names.insert(pair.name.clone())
                || !names.insert(optimized.clone())
                || !names.insert(format!("{}_image", pair.name))
            {
                return Err(reader.error("unexpected or duplicate program variants"));
            }
            image = Some(pair.name.clone());
            if target == Some(&optimized) {
                pair.name = optimized;
            }
            if binary && target.is_none_or(|name| name == pair.name) {
                candidates.push(pair);
            }
            continue;
        }
        let Some(kind) = reader.start()? else { break };
        if kind == "alias"
            && let Some(base) = &image
        {
            let name = reader.image_alias(base)?;
            if names.len() == MAX_ITEMS || !names.insert(name.to_owned()) {
                return Err(reader.error("duplicate or excessive BUILD.bazel targets"));
            }
            continue;
        }
        if kind == "load" && names.is_empty() {
            reader.load(&mut bindings)?;
            continue;
        }
        // exports_files only changes visibility. Reserve literal filenames
        // just like other targets so none can shadow a crate declaration.
        if kind == "exports_files" {
            let files = reader.strings()?;
            if files.is_empty() {
                return Err(reader.error("empty exports_files declaration"));
            }
            reader.eat(',');
            reader.require(')')?;
            for file in files {
                exported.insert(file.clone());
                if !simple_name(&file) || names.len() == MAX_ITEMS || !names.insert(file) {
                    return Err(reader.error("unsupported or duplicate exported filename"));
                }
            }
            continue;
        }
        if kind == "genrule" && bindings.contains_key("program_test") {
            reader.fixture(&mut names, &mut fixtures)?;
            continue;
        }
        if !bindings.contains_key(kind) || matches!(kind, "PANICKED" | "PROCESSOR") {
            return Err(reader.error("expected an explicitly loaded Rattle or test rule"));
        }
        let is_binary = match kind {
            "rattle_library" => Some(false),
            "program_test" | "rattle_binary" => Some(true),
            _ => None,
        };
        let rule = reader.rule(kind, is_binary, &bindings)?;
        if names.len() == MAX_ITEMS || !names.insert(rule.name.clone()) {
            return Err(reader.error("duplicate or excessive BUILD.bazel targets"));
        }
        if kind == "cc_library" {
            c_libraries.insert(rule.name, rule.c_sources);
        } else if is_binary == Some(binary) && target.is_none_or(|name| name == rule.name) {
            candidates.push(rule);
        }
    }
    let base = candidates
        .iter()
        .position(|r| r.flavor == Some(Flavor::Base))
        .unwrap_or(0);
    if candidates.is_empty() {
        return Err(reader.error("no matching BUILD.bazel target"));
    }
    let mut rule = candidates.swap_remove(base);
    if !candidates.iter().all(|r| r.variant_of(&rule)) {
        return Err(reader.error("ambiguous BUILD.bazel target"));
    }
    if !fixtures.is_subset(&rule.test_data) {
        return Err(reader.error("only selected test data may come from a fixture rule"));
    }
    rule.omitted_fixtures = fixtures;
    for label in &rule.c_edges {
        let files = label
            .strip_prefix(':')
            .and_then(|name| c_libraries.remove(name))
            .ok_or_else(|| {
                Diagnostic::new(
                    "crate-foreign",
                    "expected a unique local cc_library for each foreign edge",
                )
            })?;
        for file in files {
            if names.contains(&file) && !exported.contains(&file) {
                return Err(reader.error("a C source label points at a rule"));
            }
            if !rule.c_sources.insert(file) || rule.c_sources.len() > MAX_ITEMS {
                return Err(reader.error("duplicate or excessive foreign sources"));
            }
        }
    }
    Ok(rule)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIB: &str = "load('//bazel:rules.bzl', 'rattle_library')\n";

    #[test]
    fn literal_target_compatibility_is_not_an_ignored_attribute() {
        let source = format!(
            r#"{LIB}rattle_library(name='palette',target_compatible_with=select({{
  '//colors:bright':['@platforms//:incompatible'], '//conditions:default':[]
}}))"#
        );
        let c = select(&source, None, false).unwrap().compatibility.unwrap();
        assert_eq!(c.condition, "//colors:bright");
        assert!(!c.requires_match);
        for bad in [
            source.replace("@platforms//:incompatible", "//anything:else"),
            source.replace("'@platforms//:incompatible'", ""),
            source.replace("//conditions:default", "//colors:bright"),
            source.replace("//colors:bright", ":bright"),
            source.replace("select", "custom"),
            source.replace("[]", "flags()"),
        ] {
            assert!(select(&bad, None, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn permits_only_the_imported_processor_value() {
        let source = format!(
            "{LIB}load('//local:processor.bzl','PROCESSOR')\nrattle_library(name='engine', processor=PROCESSOR)"
        );
        assert_eq!(
            select(&source, None, false).unwrap().processor.as_deref(),
            Some("//local:processor.bzl")
        );
        for change in [
            source.replace("//local:processor.bzl", "//local:fake.bzl"),
            source.replace("processor=PROCESSOR", "processor=OTHER"),
            source.replace("processor=PROCESSOR", "processor=PROCESSOR()"),
            source.replace("processor=PROCESSOR", "processor='wide'"),
            format!("{source}\nPROCESSOR(name='fake')"),
        ] {
            assert!(select(&change, None, false).is_err());
        }
    }

    #[test]
    fn reads_only_the_selected_programs_literal_edges() {
        let source = r#"# Documentation with fake deps = [':no']
load("//tests:defs.bzl", "program_test", "errors_test")
exports_files(["palette.sh"])
program_test(
    name = "draw", status = 53, optimize_too = True,
    arguments = ['# not a comment', "x, y"], variables = {'COLOR': 'blue'},
    deps = ['//graphics:line', # ordered
            "//library/std",],
)
errors_test(name='ill_typed', src='bad.rt', expected='bad.txt', deps=['//scratch'])
"#;
        let rule = select(&source.replace('\n', "\r\n"), None, true).unwrap();
        assert_eq!(rule.name, "draw");
        assert_eq!(
            rule.deps,
            [
                Dependency::Literal("//graphics:line".into()),
                Dependency::Literal("//library/std".into())
            ]
        );
        assert!(rule.root.is_none() && rule.edition.is_none());
        assert!(select(source, Some("ill_typed"), true).is_err());
        assert!(select(source, None, false).is_err());
    }

    #[test]
    fn separates_proof_libraries_and_shell_tests_from_the_crate_graph() {
        let source = r#"load("//bazel:proofs.bzl", "rattle_logic")
load("//bazel:rules.bzl", "rattle_library", "rattle_binary")
load("@rules_shell//shell:sh_test.bzl", "sh_test")
rattle_logic(name="math", libraries={"//notes:formula": "Formula"}, visibility=[":__pkg__"])
rattle_library(name="area", logic=":math", proved=True, proves_on_build=True)
rattle_binary(name="measure", deps=[":area"], root="src/main.rs", crate_edition="2021")
sh_test(name="demo", size="small", srcs=["demo.sh"], data=[":measure"], args=["$(rootpath :measure)"])
"#;
        let library = select(source, None, false).unwrap();
        assert_eq!(library.name, "area");
        assert!(library.deps.is_empty());
        let binary = select(source, Some("measure"), true).unwrap();
        assert_eq!(binary.deps, [Dependency::Literal(":area".into())]);
        assert_eq!(binary.root.as_deref(), Some("src/main.rs"));
        assert_eq!(binary.edition.as_deref(), Some("2021"));
    }

    #[test]
    fn keeps_proof_settings_and_separate_test_harnesses_out_of_crate_edges() {
        let source = r#"load("//bazel:rules.bzl", "rattle_library", "rattle_test")
rattle_library(name="palette", needs_type_depth=2, sliced=True, deps=["//colors"])
rattle_test(name="palette_test", crate=":palette", size="small")"#;
        let rule = select(source, None, false).unwrap();
        assert_eq!(rule.deps, [Dependency::Literal("//colors".into())]);
        assert!(select(source, Some("palette_test"), true).is_err());
        for (from, to) in [
            ("needs_type_depth=2", "needs_type_depth=DEPTH"),
            ("needs_type_depth=2", "needs_type_depth=2+2"),
            ("sliced=True", "sliced=select({})"),
            ("sliced=True", "sliced=1"),
            ("crate=\":palette\"", "crate=label()"),
            ("crate=\":palette\"", "crate=\"@vendor//:palette\""),
            ("crate=\":palette\"", "deps=['//other']"),
        ] {
            assert!(
                select(&source.replace(from, to), None, false).is_err(),
                "{to}"
            );
        }
    }

    #[test]
    fn imported_exit_status_is_only_a_program_test_expectation() {
        let source = r#"load("//tests:defs.bzl", "PANICKED", "program_test")
program_test(name="stop", status=PANICKED, deps=["//trace"])"#;
        let rule = select(source, None, true).unwrap();
        assert_eq!(rule.deps, [Dependency::Literal("//trace".into())]);
        for change in [
            source.replace("\"PANICKED\", ", ""),
            source.replace("status=PANICKED", "status=PANICKED()"),
            source.replace("status=PANICKED", "status=PANICKED+1"),
            source.replace("status=PANICKED", "status=256"),
            source.replace("status=PANICKED", "status=OTHER"),
            source.replace("[\"//trace\"]", "[PANICKED]"),
            format!("{source}\nPANICKED(name='extra')"),
        ] {
            assert!(select(&change, None, true).is_err(), "{change}");
        }
    }

    #[test]
    fn requires_unique_names_and_an_unambiguous_root() {
        let source = format!(
            "{LIB}rattle_library(name='one')\nrattle_library(name='two',root='src/lib.rt')"
        );
        assert!(select(&source, None, false).is_err());
        assert!(select(&source, Some("absent"), false).is_err());
        let rule = select(&source, Some("two"), false).unwrap();
        assert_eq!(rule.root.as_deref(), Some("src/lib.rt"));
        assert!(select(&source.replace("two", "one"), Some("one"), false).is_err());
    }

    #[test]
    fn rejects_changes_to_the_source_or_computed_dependencies() {
        for attr in [
            "root='src/main.rs'",
            "root='other.rt'",
            "crate_edition='future'",
            "srcs=['extra.rt']",
            "crate_env={'A':'B'}",
            "crate_features=['extra']",
            "rust_deps=[]",
            "uses_core=False",
            "test_deps=[':helper']",
            "deps=select({'//conditions:default':[]})",
            "deps=['//p']+['//q']",
            "deps=glob(['*'])",
            "deps=[X]",
            "deps=[['//lib']]",
            "deps=['//p' '//q']",
            "deps=[r'//p']",
            "deps=['//p\\x31']",
            "deps=[],deps=[]",
            "name='other'",
            "proved=bool(1)",
            "**extra",
        ] {
            let source = format!("{LIB}rattle_library(name='unit',{attr})");
            assert!(select(&source, None, false).is_err(), "{attr}");
        }
    }

    #[test]
    fn rejects_rebinding_custom_calls_and_malformed_statements() {
        let call = "rattle_library(name='unit')";
        for prefix in [
            "",
            "# load('//bazel:rules.bzl', 'rattle_library')\n",
            "load('//local:fake.bzl','rattle_library')\n",
            "load('//bazel:rules.bzl',rattle_library='rattle_binary')\n",
            "load('//tests:defs.bzl','rattle_library')\n",
            "load('//bazel:rules.bzl','rattle_library','rattle_library')\n",
        ] {
            assert!(select(&format!("{prefix}{call}"), None, false).is_err());
        }
        for suffix in [
            "\nload('//bazel:rules.bzl','rattle_binary')",
            "\ncustom(name='extra')",
            "\nexports_files(['unit'])",
            "\nexports_files(glob(['*.sh']))",
            "\nrattle_library = replacement",
            ";",
            " + other",
            "\n  rattle_library(name='new')",
            "\nrattle_library\n(name='new')",
            "\n# comment\rhidden",
            "\n#\0",
        ] {
            assert!(select(&format!("{LIB}{call}{suffix}"), Some("unit"), false).is_err());
        }
    }

    #[test]
    fn bounds_work_and_fails_closed_at_end_of_input() {
        let source = format!("{LIB}rattle_library(name='leaf',deps=['//abc'])");
        for end in 0..source.len() {
            assert!(select(&source[..end], None, false).is_err());
        }
        let large = source.replace("'//abc'", &"'//abc',".repeat(MAX_ITEMS + 1));
        assert!(select(&large, None, false).is_err());
        assert!(select(&(source + "#" + &"x".repeat(MAX_BYTES)), None, false).is_err());
    }

    #[test]
    fn recognizes_only_the_generated_package_expressions_in_deps() {
        let root = portable_label("leaf", None);
        let sibling = portable_label("leaf", Some("mid"));
        assert_eq!(
            root,
            r#""//%sdeps/leaf:leaf" % (package_name() + "/").lstrip("/")"#
        );
        assert_eq!(
            sibling,
            r#""//%sdeps/leaf:leaf" % package_name().removesuffix("deps/mid")"#
        );
        for (expr, parent) in [(&root, None), (&sibling, Some("mid".to_owned()))] {
            let rule = select(
                &format!("{LIB}rattle_library(deps=['//library/std', {expr},], name='mid')"),
                None,
                false,
            )
            .unwrap();
            assert_eq!(
                rule.deps,
                [
                    Dependency::Literal("//library/std".into()),
                    Dependency::Portable {
                        child: "leaf".into(),
                        parent
                    }
                ]
            );
            assert!(
                select(
                    &format!("{LIB}rattle_library(name='mid', tags=[{expr}])"),
                    None,
                    false
                )
                .is_err()
            );
        }
        for expr in [
            root.replace(":leaf", ":other"),
            root.replace("//%s", "//%s/.."),
            root.replace("package_name()", "native.package_name()"),
            root.replace("package_name()", "package_name('other')"),
            root.replace("lstrip", "strip"),
            root.split_once(" % ").unwrap().0.to_owned(),
            portable_label("std", None),
            portable_label("x/y", None),
            portable_label("leaf", Some("../mid")),
            portable_label("leaf", Some("other")),
            sibling.replace("removesuffix", "removeprefix"),
            format!("{sibling}.removesuffix('/more')"),
            format!("{root} + '/extra'"),
        ] {
            let source = format!("{LIB}rattle_library(name='mid', deps=[{expr}])");
            assert!(select(&source, None, false).is_err(), "{expr}");
        }
    }
}
