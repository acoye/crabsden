//! Resolve a literal choice package with explicit, declared values only.
//! No Starlark evaluation, ambient configuration or filesystem lookup.
use super::{MAX_ITEMS, Reader, reader, simple_name};
use crate::Result;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub(crate) struct Choices {
    pub(crate) aliases: BTreeMap<String, String>,
    pub(crate) conditions: BTreeMap<String, bool>,
    pub(crate) explicit_conditions: BTreeSet<String>,
    pub(crate) defaults: BTreeMap<String, String>,
}

fn name(s: &str) -> bool {
    s.len() <= 255 && simple_name(s) && !s.ends_with('.')
}

fn relative_label(s: &str) -> bool {
    let (path, target) = s.split_once(':').map_or((s, None), |(p, t)| (p, Some(t)));
    s.len() <= 1024 && path.split('/').all(name) && target.is_none_or(name)
}

// A filegroup of program names is never a Rust dependency. Recognize this
// exact shape without interpolating the name, following labels or running it.
fn filegroup_sources(r: &mut Reader<'_>) -> Result<()> {
    r.require('[')?;
    let prefix = r.string()?;
    if !prefix
        .strip_prefix("//")
        .and_then(|s| s.strip_suffix('/'))
        .is_some_and(|s| !s.contains(':') && relative_label(s))
    {
        return Err(r.error("expected a local filegroup package prefix"));
    }
    r.require('+')?;
    for token in ["name", "for", "name", "in"] {
        if r.word()? != token {
            return Err(r.error("unsupported filegroup comprehension"));
        }
    }
    let entries = r.strings()?;
    let mut seen = BTreeSet::new();
    if entries.is_empty()
        || entries
            .iter()
            .any(|entry| !relative_label(entry) || !seen.insert(entry))
    {
        return Err(r.error("expected literal filegroup names"));
    }
    r.require(']')
}

enum Declaration {
    Choice(Vec<String>),
    Setting(String, String),
    Alias(BTreeMap<String, String>),
    Group,
}

fn declaration(r: &mut Reader<'_>, kind: &str) -> Result<(String, Declaration)> {
    let mut keys = BTreeSet::new();
    let mut target = String::new();
    let mut values = Vec::new();
    let mut table = BTreeMap::new();
    r.items(')', |r| {
        let key = r.word()?;
        if !keys.insert(key) {
            return Err(r.error("repeated choice package attribute"));
        }
        r.require('=')?;
        match (kind, key) {
            (_, "name") => target = r.string()?.into(),
            ("choice", "values") => values = r.strings()?,
            ("config_setting", "flag_values") => table = r.dictionary()?,
            ("alias", "actual") => {
                if r.word()? != "select" {
                    return Err(r.error("expected a direct select for alias"));
                }
                r.require('(')?;
                table = r.dictionary()?;
                r.eat(',');
                r.require(')')?;
            }
            ("filegroup", "srcs") => filegroup_sources(r)?,
            ("alias" | "filegroup", "tags") => {
                if r.strings()? != ["manual"] {
                    return Err(r.error("unsupported choice package tags"));
                }
            }
            ("alias" | "config_setting", "visibility") => {
                for label in r.strings()? {
                    if !label.strip_prefix(':').is_some_and(name)
                        && !label.strip_prefix("//").is_some_and(relative_label)
                    {
                        return Err(r.error("expected a local visibility label"));
                    }
                }
            }
            _ => return Err(r.error("unsupported choice package attribute")),
        }
        Ok(())
    })?;
    if !name(&target) {
        return Err(r.error("expected a simple choice package target name"));
    }
    let declaration = match kind {
        "choice" => {
            let mut seen = BTreeSet::new();
            if values.is_empty() || values.iter().any(|v| !name(v) || !seen.insert(v)) {
                return Err(r.error("expected nonempty unique choice values"));
            }
            Declaration::Choice(values)
        }
        "config_setting" if table.len() == 1 => {
            let (flag, value) = table.pop_first().expect("single setting");
            let flag = flag
                .strip_prefix(':')
                .filter(|f| name(f))
                .ok_or_else(|| r.error("expected one local choice flag"))?;
            Declaration::Setting(flag.into(), value)
        }
        "alias" if table.len() > 1 && table.contains_key("//conditions:default") => {
            Declaration::Alias(table)
        }
        "filegroup" if keys.contains("srcs") && keys.contains("tags") => Declaration::Group,
        _ => return Err(r.error("unsupported or incomplete choice package declaration")),
    };
    Ok((target, declaration))
}

pub(crate) fn parse(source: &str, defines: &BTreeMap<String, String>) -> Result<Choices> {
    let mut r = reader(source)?;
    if r.start()? != Some("load") || r.string()? != "//bazel:choice.bzl" {
        return Err(r.error("expected the choice rule load"));
    }
    r.require(',')?;
    if r.string()? != "choice" {
        return Err(r.error("expected the direct choice binding"));
    }
    r.eat(',');
    r.require(')')?;

    let mut declarations = BTreeMap::new();
    while let Some(kind) = r.start()? {
        let (target, item) = declaration(&mut r, kind)?;
        if declarations.len() == MAX_ITEMS || declarations.insert(target, item).is_some() {
            return Err(r.error("duplicate or excessive choice package targets"));
        }
    }

    let mut result = Choices::default();
    for (target, item) in &declarations {
        if let Declaration::Choice(values) = item {
            if defines.get(target).is_some_and(|v| !values.contains(v)) {
                return Err(r.error("requested value not declared by this choice"));
            }
            result.defaults.insert(target.clone(), values[0].clone());
        }
    }
    if result.defaults.is_empty() {
        return Err(r.error("missing choice declaration"));
    }
    for (target, item) in &declarations {
        if let Declaration::Setting(flag, expected) = item {
            let Some(Declaration::Choice(values)) = declarations.get(flag) else {
                return Err(r.error("unknown choice flag"));
            };
            if !values.contains(expected) {
                return Err(r.error("setting uses an undeclared choice value"));
            }
            if defines.get(flag) == Some(expected) {
                result.explicit_conditions.insert(target.clone());
            }
            result.conditions.insert(
                target.clone(),
                defines.get(flag).unwrap_or(&values[0]) == expected,
            );
        }
    }
    for (target, item) in &declarations {
        let Declaration::Alias(branches) = item else {
            continue;
        };
        let mut selected = &branches["//conditions:default"];
        let mut switch = None;
        let mut cases = BTreeSet::new();
        for (label, actual) in branches {
            if !actual.strip_prefix("//").is_some_and(relative_label) {
                return Err(r.error("expected a literal absolute local alias target"));
            }
            if label == "//conditions:default" {
                continue;
            }
            let condition = label
                .strip_prefix(':')
                .ok_or_else(|| r.error("expected a local condition"))?;
            let Some(Declaration::Setting(flag, value)) = declarations.get(condition) else {
                return Err(r.error("unknown alias condition"));
            };
            // Different flags may match together. Also refuse two names
            // for the same case, even if neither is the current default.
            if switch.replace(flag).is_some_and(|prior| prior != flag) || !cases.insert(value) {
                return Err(r.error("ambiguous alias conditions"));
            }
            if result.conditions[condition] {
                selected = actual;
            }
        }
        result.aliases.insert(target.clone(), selected.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(source: &str) -> Result<Choices> {
        super::parse(source, &BTreeMap::new())
    }

    #[test]
    fn uses_declared_overrides_and_keeps_default_provenance() {
        let valid = BTreeMap::from([("paint".into(), "dark-blue".into())]);
        let selected = super::parse(BASE, &valid).unwrap();
        assert_eq!(selected.aliases["tint"], "//color/ink:tint");
        assert_eq!(selected.defaults["paint"], "teal");
        assert!(selected.conditions["blue"]);
        let unknown = BTreeMap::from([("paint".into(), "cyan".into())]);
        assert!(super::parse(BASE, &unknown).is_err());
    }

    const BASE: &str = r#"load('//bazel:choice.bzl', 'choice')
choice(values=['teal', 'dark-blue', 'sand'], name='paint')
config_setting(name='blue', flag_values={':paint':'dark-blue'})
config_setting(name='green', flag_values={':paint':'teal'}, visibility=[':__subpackages__'])
alias(name='tint', actual=select({
    ':blue': '//color/ink:tint',
    '//conditions:default': '//color/neutral:tint',
}), tags=['manual'], visibility=['//color:__subpackages__'])
"#;

    const GROUP: &str = r#"filegroup(name='samples', tags=['manual'],
    srcs=['//art/tools/' + name for name in ['card', 'viz/plot:demo',]],
)"#;

    #[test]
    fn resolves_default_or_matching_case_without_evaluating_a_program_group() {
        let source = format!(
            "{BASE}alias(name='hue', actual=select({{':green':'//art/hue', ':blue':'//ink/hue', '//conditions:default':'//base/hue'}}))\n{GROUP}"
        );
        let result = parse(&source.replace('\n', "\r\n")).unwrap();
        assert_eq!(
            result.defaults,
            BTreeMap::from([("paint".into(), "teal".into())])
        );
        assert_eq!(
            result.conditions,
            BTreeMap::from([("green".into(), true), ("blue".into(), false)])
        );
        assert_eq!(
            result.aliases,
            BTreeMap::from([
                ("tint".into(), "//color/neutral:tint".into()),
                ("hue".into(), "//art/hue".into()),
            ])
        );
        let other = parse(&BASE.replace("'teal', 'dark-blue'", "'dark-blue', 'teal'")).unwrap();
        assert_eq!(other.aliases["tint"], "//color/ink:tint");
    }

    #[test]
    fn rejects_unbound_choices_incomplete_cases_and_computed_attributes() {
        for (original, bad) in [
            ("//bazel:choice.bzl", "//local:flags.bzl"),
            ("'choice')", "'choice', 'other')"),
            ("'choice')", "choice='choice')"),
            ("'teal', 'dark-blue', 'sand'", ""),
            ("'sand'", "'teal'"),
            ("'sand'", "more()"),
            ("name='paint'", "name='paint', name='different'"),
            ("name='blue'", "name='green'"),
            ("name='tint'", "name='paint'"),
            ("':paint':'dark-blue'", "':other':'dark-blue'"),
            ("':paint':'dark-blue'", "':paint':'unknown'"),
            (
                "':paint':'dark-blue'",
                "':paint':'dark-blue', ':paint':'sand'",
            ),
            ("':paint':'dark-blue'", "'paint':'dark-blue'"),
            ("':paint':'dark-blue'", "':paint':'dark-blue', ':x':'x'"),
            ("':blue'", "':absent'"),
            ("':blue'", "':paint'"),
            ("'//conditions:default': '//color/neutral:tint',", ""),
            ("'//conditions:default'", "':green'"),
            (
                "'//conditions:default'",
                "'//conditions:default':'//bogus', '//conditions:default'",
            ),
            ("//color/ink:tint", "@vendor//:ink"),
            ("//color/ink:tint", "//color/../ink"),
            ("'//color/ink:tint'", "target_name()"),
            ("actual=select(", "actual=other("),
            ("tags=['manual']", "tags=glob(['*'])"),
            ("//color:__subpackages__", "../other"),
        ] {
            assert_ne!(BASE.replace(original, bad), BASE);
            assert!(parse(&BASE.replace(original, bad)).is_err(), "{bad}");
        }
        for extra in [
            "load('//bazel:choice.bzl','choice')",
            "choice = shadow",
            "alias(name='none')",
            "x(name='extra')",
            "  choice(name='extra',values=['one'])",
            "choice(name='x',values=['one']); choice(name='y',values=['two'])",
            "genrule(name='example',cmd='print')",
        ] {
            assert!(parse(&format!("{BASE}{extra}")).is_err(), "{extra}");
        }
    }

    #[test]
    fn rejects_competing_conditions_even_when_inactive() {
        for before in [
            "config_setting(name='other',flag_values={':paint':'dark-blue'})",
            "choice(name='size',values=['small','large'])\nconfig_setting(name='other',flag_values={':size':'large'})",
        ] {
            let source = format!(
                "{BASE}{before}\nalias(name='extra',actual=select({{':other':'//a', ':blue':'//b', '//conditions:default':'//c'}}))"
            );
            assert!(parse(&source).is_err());
        }
    }

    #[test]
    fn filegroup_must_be_only_the_inert_literal_list_form() {
        for (old, bad) in [
            ("name='samples'", "name='paint'"),
            ("//art/tools/", "../other/"),
            ("+ name", "+ name.upper()"),
            ("for name", "for key"),
            ("'card'", "generate()"),
            ("'card'", "'../other'"),
            ("'card'", "'viz/plot:demo'"),
            ("'card'", "'%s' % item"),
            ("['card', 'viz/plot:demo',]", "inputs"),
            ("'viz/plot:demo',]", "'viz/plot:demo',] if test"),
            ("tags=['manual']", "cmd='echo'"),
        ] {
            assert!(
                parse(&format!("{BASE}{}", GROUP.replace(old, bad))).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn bounds_the_number_of_literal_targets() {
        let mut source = BASE.to_owned();
        for n in 0..MAX_ITEMS {
            source.push_str(&format!("choice(name='unit{n}',values=['plain'])\n"));
        }
        assert!(parse(&source).is_err());
    }
}
