use crabsden::{Result, project};

fn select(source: &str) -> Result<String> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lib.rs");
    std::fs::write(&file, source).unwrap();
    let package = project::convert(&file, "example", Some("crate::app::run"), false, None)?;
    Ok(package.file("src/lib.rt").unwrap().to_owned())
}

#[test]
fn associated_paths_preserve_nominal_ownership_and_private_boundaries() {
    let source = r#"
        mod first {
            pub struct Entry(pub u8);
            impl Entry {
                fn new() -> Self { Entry(5) }
                pub fn build() -> Self { Self::new() }
            }
        }
        mod second {
            pub struct Other(pub u8);
            impl Other { pub fn new() -> Self { Other(6) } }
        }
        mod app {
            use super::second::Other as Public;
            pub fn run() -> u8 {
                let v: Vec<u8> = Vec::new();
                let n = Public::new();
                let entry = super::first::Entry::build();
                n.0 + entry.0 + v.len() as u8
            }
        }
    "#;
    let rt = select(source).unwrap();
    crabsden::checks::compile(crabsden::to_rust(&rt, "example").unwrap()).unwrap();
    for bad in [
        source.replace("Entry::build()", "Entry::new()"),
        source.replace(
            "super::second::Other as Public",
            "super::first::Entry as Public",
        ),
        source.replace(
            "let n = Public::new();",
            "let n = Public::new(); let _ = super::first::Entry::new();",
        ),
        source.replace(
            "let n = Public::new();",
            "type Alias = super::first::Entry; let n = Alias::new();",
        ),
    ] {
        assert_eq!(select(&bad).unwrap_err().code, "module-visibility");
    }
}

#[test]
fn literal_membership_cannot_refer_to_an_unrelated_private_method() {
    let source = r#"
        mod model {
            pub struct Entry(pub u8);
            impl Entry { fn contains(&self, x: &u8) -> bool { self.0 == *x } }
        }
        mod app {
            pub fn run(e: crate::model::Entry) -> bool {
                b"!%".contains(&e.0) || (b'a'..=b'f').contains(&e.0)
            }
        }"#;
    let code = select(source).unwrap();
    assert!(!code.contains("fn contains"));
    crabsden::checks::compile(crabsden::to_rust(&code, "example").unwrap()).unwrap();
    for bad in [
        source.replace("b\"!%\"", "e"),
        source.replace("(b'a'..=b'f')", "(e)"),
    ] {
        assert_eq!(select(&bad).unwrap_err().code, "module-visibility");
    }
}

#[test]
fn standard_derives_do_not_share_the_type_or_value_namespace() {
    let unit = select(
        r#"
        mod model {
            pub type Debug = i32;
            const Hash: i32 = 0;
            struct Clone;
            #[derive(Clone, Debug, Hash)]
            pub struct Entry(pub Debug);
        }
        mod app { pub fn run(e: crate::model::Entry) -> i32 { e.0 } }
        "#,
    )
    .unwrap();
    assert!(unit.contains("#[derive(Clone, Debug, Hash)]"));
    assert!(unit.contains("type Debug"));
}

#[test]
fn imports_macros_and_nonstandard_derives_still_block_selection() {
    for (prefix, items, derive, message) in [
        ("", "use vendor::Clone;", "derive(Clone)", "shadowed"),
        (
            "",
            "use vendor::X as Clone; struct Clone;",
            "r#derive(Clone)",
            "shadowed",
        ),
        ("", "use vendor::derive;", "derive(Clone)", "shadowed"),
        (
            "macro_rules! Clone { () => {} }",
            "",
            "derive(Clone)",
            "shadowed",
        ),
        (
            "",
            "use vendor::Encode;",
            "derive(Clone, Encode)",
            "standard derives",
        ),
        ("", "", "derive(vendor::Encode)", "standard derives"),
    ] {
        let source = format!(
            "{prefix} mod app {{ {items} #[{derive}] pub struct Entry; pub fn run(_: Entry) {{}} }}"
        );
        let err = select(&source).unwrap_err();
        assert_eq!(err.code, "unsupported-derive");
        assert!(err.message.contains(message), "{err}");
    }
}

#[test]
fn follows_method_references_and_constants_without_unrelated_dependencies() {
    let unit = select(
        r#"
        mod model {
            use vendor::Encode;
            #[derive(Encode)] pub struct External;
            pub struct Number(pub i32);
            impl Number {
                const BASE: i32 = 4;
                fn value(&self) -> i32 { Self::BASE + self.0 }
                pub fn read(&self) -> i32 { let f = <Self>::value; f(self) }
                pub fn elsewhere(&self) -> External { External }
            }
        }
        mod app { pub fn run(n: crate::model::Number) -> i32 { n.read() } }
        "#,
    )
    .unwrap();
    for kept in ["const BASE", "fn value", "fn read"] {
        assert_eq!(unit.matches(kept).count(), 1, "{unit}");
    }
    assert!(!unit.contains("elsewhere"));
    assert!(!unit.contains("External"));
}

#[test]
fn keeps_whole_trait_impls_and_reopens_inherent_impls_across_dependencies() {
    let unit = select(
        r#"
        mod model {
            pub struct Number(pub i32);
            pub trait Evaluate {
                fn input(&self) -> i32;
                fn output(&self) -> i32;
            }
            impl Number {
                pub fn read(&self) -> i32 { self.input() }
                fn initial(&self) -> i32 { self.0 }
                fn unrelated(&self) -> i32 { vendor::unknown() }
            }
            impl Evaluate for Number {
                fn input(&self) -> i32 { self.initial() }
                fn output(&self) -> i32 { self.0 + 1 }
            }
        }
        mod app { pub fn run(n: crate::model::Number) -> i32 { n.read() } }
        "#,
    )
    .unwrap();
    assert_eq!(unit.matches("fn input").count(), 2);
    assert_eq!(unit.matches("fn output").count(), 2);
    assert!(unit.contains("fn initial"));
    assert!(!unit.contains("unrelated"));
}

#[test]
fn formatting_macros_retain_implicit_write_fmt_dispatch() {
    let unit = select(
        r#"
        mod model {
            pub struct Sink;
            impl Sink {
                pub fn write_fmt(&mut self, _: std::fmt::Arguments<'_>) -> i32 { 4 }
                pub fn other(&self) { vendor::unknown(); }
            }
        }
        mod app {
            pub fn run(mut s: crate::model::Sink) -> i32 { write!(s, "a") + writeln!(s) }
        }
        "#,
    )
    .unwrap();
    assert!(unit.contains("fn write_fmt"));
    assert!(!unit.contains("fn other"));
}

#[test]
fn rejects_hidden_dependencies_in_reached_or_opaque_members() {
    for method in [
        "fn hidden(&self) { vendor::unknown(); }",
        "fn other(&self) { generate!(); }",
        "#[transform] fn other(&self) {}",
        "fn other(&self) { impl vendor::Trait for Model {} }",
    ] {
        let call = if method.starts_with("fn hidden") {
            "self.hidden()"
        } else {
            ""
        };
        let source = format!(
            "mod app {{ pub struct Model; impl Model {{ pub fn read(&self) {{ {call} }} {method} }}
             pub fn run(x: Model) {{ x.read() }} }}"
        );
        assert!(select(&source).is_err(), "{method}");
    }
}

#[test]
fn self_fields_are_checked_on_the_resolved_subject_in_the_impl_module() {
    let source = r#"
        mod model {
            pub struct Entry(pub u8);
            pub struct Record { pub score: u8 }
        }
        mod hidden {
            pub struct Secret(u8);
            pub struct Notes { score: u8 }
        }
        mod methods {
            use crate::model::{Entry as Input, Record};
            impl Input {
                pub fn replace(&mut self, n: u8) { self.0 = n; }
                pub fn into_value(self) -> u8 { self.0 }
            }
            impl Record {
                pub fn read(&self) -> u8 { self.score }
            }
        }
        mod app {
            pub fn run(mut item: crate::model::Entry, row: crate::model::Record,
                       _: crate::hidden::Secret, _: crate::hidden::Notes) -> u8 {
                item.replace(row.read());
                item.into_value()
            }
        }
    "#;
    let rt = select(source).unwrap();
    let compact = rt.split_whitespace().collect::<String>();
    assert!(compact.contains("implcrate::Entry") && compact.contains("implcrate::Record"));
    assert!(compact.contains("self.score") && compact.contains("self.0"));
    for hidden in [
        source.replace("Entry(pub u8)", "Entry(u8)"),
        source.replace("pub score:", "score:"),
        source.replace("Entry(pub u8)", "Entry(pub(in crate::model) u8)"),
    ] {
        assert_eq!(select(&hidden).unwrap_err().code, "module-visibility");
    }
}

#[test]
fn exact_inherent_tuple_return_keeps_the_method_and_its_dependencies() {
    let source = r#"
        mod a {
            const STEP: u8 = 2;
            pub struct Count(u8);
            impl Count {
                pub fn read(&self) -> u8 { self.pair().0 }
                fn pair(&self) -> (u8,u8) { (self.0, STEP) }
            }
        }
        mod other { pub struct Private(u8); }
        mod app {
            pub fn run(n: crate::a::Count, _: crate::other::Private) -> u8 { n.read() }
        }
    "#;
    let rt = select(source).unwrap();
    assert_eq!(rt.matches("fn pair").count(), 1);
    assert!(rt.contains("const STEP") && rt.contains("self.pair().0"));
    assert!(select(&source.replace("STEP)", "vendor::missing())")).is_err());
}

#[test]
fn unresolved_receivers_keep_the_conservative_visibility_check() {
    let source = r#"
        mod other { pub struct Private(u8); }
        mod model {
            pub struct Count(pub u8);
            impl Count {
                fn pair(&self) -> (u8,u8) { (0,1) }
                pub fn read(self, other: crate::other::Private) -> u8 { BODY }
            }
        }
        mod app {
            pub fn run(n: crate::model::Count, item: crate::other::Private) -> u8 { n.read(item) }
        }
    "#;
    for body in [
        "other.0",
        "let other = &other; other.0",
        "fn inner(x: crate::other::Private) -> u8 { x.0 } inner(other)",
        "impl crate::other::Private { fn inner(self) -> u8 { self.0 } } other.inner()",
    ] {
        assert_eq!(
            select(&source.replace("BODY", body)).unwrap_err().code,
            "module-visibility",
            "{body}"
        );
    }

    // With a by-value receiver, a trait method can win before the inherent
    // pair(&self) is considered. Its result has a private tuple field.
    let shadowed = source.replace("BODY", "self.pair().0").replace(
        "impl Count {",
        r#"
        pub trait Alternate { fn pair(self) -> crate::other::Private; }
        impl Alternate for Count {
            fn pair(self) -> crate::other::Private { loop {} }
        }
        impl Count {
    "#,
    );
    assert_eq!(select(&shadowed).unwrap_err().code, "module-visibility");
}

#[test]
fn struct_literals_use_the_owner_before_flattening() {
    let source = r#"
        mod model {
            pub struct Entry { pub score: u8 }
            pub const BASE: u8 = 4;
        }
        mod hidden { pub struct Notes { score: u8 } }
        mod app {
            use crate::model::{Entry as Input, BASE as score};
            impl Input {
                pub fn initial() -> Self { Self { score } }
            }
            pub fn run(_: crate::hidden::Notes) -> u8 {
                Input::initial().read() + Input { score: 2 }.score
            }
            impl Input {
                fn read(&self) -> u8 { self.score }
            }
        }
    "#;
    let rt = select(source).unwrap();
    let compact = rt.split_whitespace().collect::<String>();
    assert!(compact.contains("Self{score:crate::BASE"), "{rt}");
    assert!(compact.contains("structNotes"), "{rt}");
    crabsden::checks::compile(crabsden::to_rust(&rt, "example").unwrap()).unwrap();
    for hidden in [
        source.replace("pub score:", "score:"),
        source.replace("pub score:", "pub(in crate::model) score:"),
    ] {
        assert_eq!(select(&hidden).unwrap_err().code, "module-visibility");
    }
}

#[test]
fn struct_literals_still_check_dependencies_unknown_receivers_and_update_privacy() {
    let source = r#"
        mod model {
            pub struct Open { pub score: u8 }
            pub struct Hidden { pub rank: u8, score: u8 }
            pub struct Wrapper { pub rank: u8 }
        }
        mod app {
            use crate::model::{Hidden, Open, Wrapper};
            pub fn run(item: Hidden) { let _ = BODY; }
        }
    "#;
    for body in [
        "Open { score: item.score }",
        "Hidden { rank: 1, score: 2 }",
        "Hidden { rank: 1, ..item }",
        "{ type Alias = Hidden; Alias { rank: 1, ..item } }",
        "Wrapper { rank: 1 }.score",
    ] {
        let input = source.replace("BODY", body);
        assert_eq!(
            select(&input).unwrap_err().code,
            "module-visibility",
            "{body}"
        );
    }
    assert!(select(&source.replace("BODY", "Open { score: vendor::missing() }")).is_err());
    let public = source
        .replace(", score: u8", ", pub score: u8")
        .replace("BODY", "Hidden { rank: 1, ..item }");
    let rt = select(&public).unwrap();
    crabsden::checks::compile(crabsden::to_rust(&rt, "example").unwrap()).unwrap();
}
