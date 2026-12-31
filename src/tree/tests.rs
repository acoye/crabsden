use super::*;
use std::fs;
use tempfile::TempDir;

fn fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, body) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }
    dir
}

#[test]
fn rust_snapshot_is_exact_and_follows_only_declarations() {
    let files = [
        (
            "src/main.rs",
            "pub mod r#type; // mod bogus;\r\n#[cfg(test)] mod tests {}\r\n",
        ),
        ("src/type.rs", "mod nested;"),
        ("src/type/nested/mod.rs", "mod inline { mod leaf; }"),
        (
            "src/type/nested/inline/leaf.rs",
            "const EXAMPLE: &str = \"mod bogus;\"; // π\r\n",
        ),
    ];
    let dir = fixture(&files);
    fs::write(dir.path().join("src/bogus.rs"), [0xff]).unwrap();
    fs::write(dir.path().join("src/type.rt"), "unrelated").unwrap();
    assert_eq!(
        read(dir.path(), Path::new("src/main.rs"), Language::Rust).unwrap(),
        files
            .into_iter()
            .map(|(p, s)| (p.into(), s.into()))
            .collect()
    );
}

#[test]
fn overrides_respect_file_and_inline_module_directories() {
    let files = [
        ("lib.rs", "mod outer;"),
        (
            "outer.rs",
            r#"#[path="support/inner.rs"] mod renamed; mod inline { #[path="a.rs"] mod item; }"#,
        ),
        ("support/inner.rs", "mod child;"),
        ("support/child.rs", ""),
        ("outer/inline/a.rs", ""),
    ];
    let dir = fixture(&files);
    for language in [Language::Rust, Language::Rattle] {
        assert_eq!(
            read(dir.path(), Path::new("lib.rs"), language)
                .unwrap()
                .len(),
            files.len()
        );
    }
}

#[test]
fn rattle_discovers_mixed_dialects_from_projection_and_keeps_contracts() {
    let files = [
        (
            "src/lib.rt",
            "#![dialect(Rust)]\nmod outer;\npub fn answer() -> u8 ensures { ⊤ } { 42 }",
        ),
        ("src/outer/mod.rs", "mod child;"),
        (
            "src/outer/child.rt",
            "#[total] pub fn one() -> u8 ensures { ⊤ } { 1 }",
        ),
    ];
    let dir = fixture(&files);
    fs::write(dir.path().join("src/outer/mod.rt"), "unrelated").unwrap();
    let root = Path::new("src/lib.rt");
    assert_eq!(
        read(dir.path(), root, Language::Rattle).unwrap(),
        files
            .into_iter()
            .map(|(p, s)| (p.into(), s.into()))
            .collect()
    );
    fs::write(dir.path().join("src/outer.rt"), "").unwrap();
    assert_eq!(
        read(dir.path(), root, Language::Rattle).unwrap_err().code,
        "module-ambiguous"
    );
}

#[test]
fn rust_dialect_reaches_external_descendants_before_drop_projection() {
    let leaf = "pub fn keep<T: Drop>(_: T, _: impl Drop) {}";
    assert_eq!(reverse::project(leaf).unwrap_err().code, "drop-bound");
    let dir = fixture(&[
        ("lib.rt", "#![dialect(Rust)]\nmod child;"),
        (
            "child.rt",
            "#[total] fn marker() ensures { ⊤ } {} mod leaf;",
        ),
        ("child/leaf.rt", leaf),
    ]);
    let (files, rust) =
        read_with_dialects(dir.path(), Path::new("lib.rt"), Language::Rattle).unwrap();
    assert_eq!(rust, files.keys().cloned().collect());
    let path = Path::new("child/leaf.rt");
    let out = reverse::project_with_dialect(&files[path], rust.contains(path)).unwrap();
    assert_eq!(out.rust, leaf);
    assert!(out.erasures.is_empty());
}

#[test]
fn inline_dialect_reaches_only_that_branch() {
    let leaf = "pub fn keep<T: Drop>(_: T) {}";
    let dir = fixture(&[
        (
            "lib.rt",
            r#"
            mod outer {
                mod selected { #![dialect(Rust)] mod nested { mod leaf; } }
                // #![dialect(Rust)]
                mod sibling;
            }
        "#,
        ),
        ("outer/selected/nested/leaf.rt", leaf),
        ("outer/sibling.rt", leaf),
    ]);
    let (files, rust) =
        read_with_dialects(dir.path(), Path::new("lib.rt"), Language::Rattle).unwrap();
    assert_eq!(
        rust,
        BTreeSet::from(["outer/selected/nested/leaf.rt".into()])
    );
    let sibling = Path::new("outer/sibling.rt");
    let out = reverse::project_with_dialect(&files[sibling], rust.contains(sibling)).unwrap();
    assert_eq!(out.rust, "pub fn keep<T>(_: T) {}");
}

#[test]
fn rust_extension_ends_inheritance_but_allows_an_explicit_restart() {
    let dir = fixture(&[
        ("lib.rt", "#![dialect(Rust)] mod bridge;"),
        ("bridge.rs", "mod inline { mod plain; mod explicit; }"),
        ("bridge/inline/plain.rt", "pub fn native<T: Drop>(_: T) {}"),
        ("bridge/inline/explicit.rt", "#![dialect(Rust)] mod leaf;"),
        (
            "bridge/inline/explicit/leaf.rt",
            "pub fn keep(_: impl Drop) {}",
        ),
    ]);
    let (_, rust) = read_with_dialects(dir.path(), Path::new("lib.rt"), Language::Rattle).unwrap();
    assert_eq!(
        rust,
        BTreeSet::from([
            "lib.rt".into(),
            "bridge/inline/explicit.rt".into(),
            "bridge/inline/explicit/leaf.rt".into(),
        ])
    );
    fs::write(
        dir.path().join("bridge/inline/explicit/leaf.rt"),
        "#![dialect(Rattle)]",
    )
    .unwrap();
    assert!(read_with_dialects(dir.path(), Path::new("lib.rt"), Language::Rattle).is_err());
}

#[test]
fn rattle_never_loads_contracts_via_a_path_override() {
    let dir = fixture(&[
        ("lib.rs", r#"#[path="bridge.rs"] mod inner;"#),
        ("bridge.rs", "mod nested;"),
        ("nested/mod.rs", "mod leaf;"),
        ("nested/leaf.rt", ""),
    ]);
    let root = Path::new("lib.rs");
    assert_eq!(
        read(dir.path(), root, Language::Rattle).unwrap_err().code,
        "module-path"
    );
    fs::write(dir.path().join(root), r#"#[path="nested/leaf.rt"] mod a;"#).unwrap();
    assert_eq!(
        read(dir.path(), root, Language::Rattle).unwrap_err().code,
        "module-path"
    );
    fs::write(dir.path().join("lib.rt"), r#"#[path="bridge.rs"] mod a;"#).unwrap();
    assert!(read(dir.path(), Path::new("lib.rt"), Language::Rattle).is_err());
    fs::write(dir.path().join(root), "mod nested;").unwrap();
    assert_eq!(read(dir.path(), root, Language::Rattle).unwrap().len(), 3);
}

#[test]
fn rejects_ambiguous_missing_recursive_and_conditional_declarations() {
    let dir = fixture(&[
        ("both.rs", ""),
        ("both/mod.rs", ""),
        ("first.rs", r#"#[path="lib.rs"] mod back;"#),
        ("leaf.rs", ""),
        ("Leaf.rs", ""),
    ]);
    for (source, code) in [
        ("mod missing;", "module-source"),
        ("mod both;", "module-ambiguous"),
        ("mod leaf; mod r#leaf {}", "module-ambiguous"),
        ("mod leaf; mod Leaf;", "module-ambiguous"),
        (
            r#"mod leaf; #[path="leaf.rs"] mod again;"#,
            "module-ambiguous",
        ),
        ("mod first;", "module-cycle"),
        (
            r#"#[path="leaf.rs"] #[path="leaf.rs"] mod x;"#,
            "module-ambiguous",
        ),
        (r#"#[path=concat!("leaf", ".rs")] mod x;"#, "module-path"),
        (r#"#[path="../leaf.rs"] mod x;"#, "module-path"),
        (r#"#[path="leaf.rs"] mod x {}"#, "module-path"),
        ("#[cfg(unix)] mod leaf;", "module-cfg"),
        ("#[cfg(unix)] mod inner { mod leaf; }", "module-cfg"),
        (r#"#[cfg_attr(test, path="leaf.rs")] mod x;"#, "module-cfg"),
        ("#![cfg(test)] mod leaf;", "module-cfg"),
        (r#"fn main() { #[path="leaf.rs"] mod x; }"#, "module-scope"),
        ("fn broken(", "rust-syntax"),
    ] {
        fs::write(dir.path().join("lib.rs"), source).unwrap();
        assert_eq!(
            read(dir.path(), Path::new("lib.rs"), Language::Rust)
                .unwrap_err()
                .code,
            code,
            "{source}"
        );
    }
}

#[test]
fn rejects_nonportable_and_escaping_roots_before_opening_them() {
    let dir = fixture(&[("src/lib.rs", "")]);
    for root in [
        "../lib.rs",
        "/lib.rs",
        "src/./lib.rs",
        "src//lib.rs",
        "src/lib.rs/",
        "src/lib.rt",
        "src/NUL.rs",
        "C:\\lib.rs",
        ".secret.rs",
    ] {
        assert_eq!(
            read(dir.path(), Path::new(root), Language::Rust)
                .unwrap_err()
                .code,
            "module-path",
            "{root}"
        );
    }
}

#[cfg(unix)]
#[test]
fn rejects_linked_roots_files_and_directories() {
    use std::os::unix::fs::symlink;
    let dir = fixture(&[("src/lib.rs", "mod leaf;"), ("outside/mod.rs", "")]);
    let base = dir.path();
    symlink(base.join("outside"), base.join("alias")).unwrap();
    symlink(base.join("outside/mod.rs"), base.join("src/leaf.rs")).unwrap();
    symlink(base.join("outside"), base.join("src/branch")).unwrap();
    assert!(read(&base.join("alias"), Path::new("mod.rs"), Language::Rust).is_err());
    assert!(read(base, Path::new("src/lib.rs"), Language::Rust).is_err());
    fs::write(base.join("src/lib.rs"), "mod branch;").unwrap();
    assert!(read(base, Path::new("src/lib.rs"), Language::Rust).is_err());
}

#[test]
fn limits_and_utf8_errors_are_fatal() {
    let dir = fixture(&[("lib.rs", "abc")]);
    let root = Path::new("lib.rs");
    let file = dir.path().join(root);
    assert_eq!(
        snapshot(File::open(&file).unwrap(), &mut 2)
            .unwrap_err()
            .code,
        "module-limit"
    );
    fs::write(&file, [0xff]).unwrap();
    assert!(read(dir.path(), root, Language::Rust).is_err());
    File::create(&file)
        .unwrap()
        .set_len(MAX_FILE as u64 + 1)
        .unwrap();
    assert_eq!(
        read(dir.path(), root, Language::Rust).unwrap_err().code,
        "module-limit"
    );
    let many: String = (0..=MAX_MODULES)
        .map(|i| format!("mod m{i} {{}}\n"))
        .collect();
    fs::write(&file, many).unwrap();
    assert_eq!(
        read(dir.path(), root, Language::Rust).unwrap_err().code,
        "module-limit"
    );
    for i in 0..=MAX_DEPTH {
        let file = if i == 0 {
            file.clone()
        } else {
            dir.path().join(format!("{i}.rs"))
        };
        fs::write(file, format!(r#"#[path="{}.rs"] mod next;"#, i + 1)).unwrap();
    }
    assert_eq!(
        read(dir.path(), root, Language::Rust).unwrap_err().code,
        "module-limit"
    );
}
