//! Recognize test-only declarations without expanding a label, running a
//! command, or interpreting a Starlark expression.
use super::{Dependency, Reader, Rule, simple_name};
use crate::Result;
use std::collections::BTreeSet;

impl<'a> Reader<'a> {
    fn keyword(&mut self, expected: &str) -> Result<()> {
        if self.word()? != expected {
            return Err(self.error("unexpected test declaration token"));
        }
        Ok(())
    }

    pub(super) fn assignment(&mut self) -> bool {
        self.trivia();
        let rest = self.rest;
        let found =
            self.word().is_ok() && self.rest.trim_start_matches([' ', '\t']).starts_with('=');
        self.rest = rest;
        found
    }

    // Only a private data list immediately consumed by a single shell test.
    // Uppercase names cannot replace rule functions. Reserve imported constants.
    pub(super) fn harness(&mut self) -> Result<&'a str> {
        let list = self.word()?;
        if !list.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
            || matches!(list, "PROCESSOR" | "PANICKED")
        {
            return Err(self.error("expected a shell test data constant"));
        }
        self.require('=')?;
        let labels = self.strings()?;
        if labels.is_empty()
            || labels.iter().any(|label| {
                let path = label.strip_prefix("//").unwrap_or(label);
                let (path, target) = path
                    .split_once(':')
                    .map_or((path, None), |(p, t)| (p, Some(t)));
                !path.split('/').all(simple_name) || !target.is_none_or(simple_name)
            })
            || self.start()? != Some("sh_test")
        {
            return Err(self.error("expected literal data labels followed by a shell test"));
        }
        let mut keys = BTreeSet::new();
        let mut name = "";
        self.items(')', |s| {
            let key = s.word()?;
            if !keys.insert(key) {
                return Err(s.error("duplicate shell test attribute"));
            }
            s.require('=')?;
            match key {
                "name" => name = s.string()?,
                "data" => s.keyword(list)?,
                "args" => {
                    s.require('[')?;
                    if s.string()? != "$(rootpath %s)" {
                        return Err(s.error("expected a shell test rootpath argument"));
                    }
                    s.require('%')?;
                    let var = s.word()?;
                    if !var.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                        || matches!(
                            var,
                            "and"
                                | "else"
                                | "for"
                                | "if"
                                | "in"
                                | "not"
                                | "or"
                                | "def"
                                | "load"
                                | "lambda"
                                | "return"
                                | "pass"
                                | "continue"
                                | "break"
                        )
                    {
                        return Err(s.error("expected a shell test argument variable"));
                    }
                    for token in ["for", var, "in", list] {
                        s.keyword(token)?;
                    }
                    s.require(']')?;
                }
                _ => s.metadata("sh_test", key)?,
            }
            Ok(())
        })?;
        if !simple_name(name) || !["args", "data", "srcs"].iter().all(|k| keys.contains(k)) {
            return Err(self.error("incomplete shell test harness"));
        }
        Ok(name)
    }

    // The two builds share the exact same declaration. Only the name and
    // optimization flags may depend on the pair, never crate inputs.
    pub(super) fn pair(&mut self) -> Result<Rule> {
        self.require('[')?;
        self.keyword("program_test")?;
        self.require('(')?;
        let mut rule = Rule::default();
        let mut keys = BTreeSet::new();
        self.items(')', |s| {
            let key = s.word()?;
            if !keys.insert(key) {
                return Err(s.error("duplicate program variant attribute"));
            }
            s.require('=')?;
            match key {
                "name" => s.keyword("name")?,
                "o3" | "whole_program" => s.keyword("o3")?,
                "deps" => rule.deps = s.strings()?.into_iter().map(Dependency::Literal).collect(),
                "status" => {
                    let status = s.word()?;
                    if !status.parse::<u8>().is_ok_and(|v| v.to_string() == status) {
                        return Err(s.error("expected a literal program exit status"));
                    }
                }
                "cc_deps" | "rust_deps" => s.empty_foreign_edges()?,
                "axioms" | "interpret" => s.metadata("program_test", key)?,
                _ => return Err(s.error("unsupported program variant attribute")),
            }
            Ok(())
        })?;
        if !["name", "o3", "whole_program"]
            .iter()
            .all(|k| keys.contains(k))
        {
            return Err(self.error("incomplete program variant declaration"));
        }
        self.keyword("for")?;
        self.keyword("name")?;
        self.require(',')?;
        self.keyword("o3")?;
        self.keyword("in")?;
        self.require('[')?;
        self.require('(')?;
        let base = self.string()?;
        self.require(',')?;
        self.keyword("False")?;
        self.require(')')?;
        self.require(',')?;
        self.require('(')?;
        if !simple_name(base) || self.string()?.strip_suffix(".o3") != Some(base) {
            return Err(self.error("expected a base name and its optimized variant"));
        }
        self.require(',')?;
        self.keyword("True")?;
        self.require(')')?;
        self.eat(',');
        self.require(']')?;
        self.require(']')?;
        rule.name = base.to_owned();
        Ok(rule)
    }

    pub(super) fn image_alias(&mut self, base: &str) -> Result<&'a str> {
        let mut keys = BTreeSet::new();
        let mut name = "";
        let mut actual = "";
        self.items(')', |s| {
            let key = s.word()?;
            if !keys.insert(key) {
                return Err(s.error("duplicate image alias attribute"));
            }
            s.require('=')?;
            match key {
                "name" => name = s.string()?,
                "actual" => actual = s.string()?,
                "tags" | "visibility" => s.metadata("alias", key)?,
                _ => return Err(s.error("unsupported image alias attribute")),
            }
            Ok(())
        })?;
        if !simple_name(name) || actual != format!(":{base}_image") {
            return Err(self.error("expected an alias of the local test image"));
        }
        Ok(name)
    }

    pub(super) fn empty_foreign_edges(&mut self) -> Result<()> {
        if !self.strings()?.is_empty() {
            return Err(crate::Diagnostic::new(
                "crate-foreign",
                "cannot project external C or Rust link dependencies into a closed Rattle workspace",
            ));
        }
        Ok(())
    }
}
