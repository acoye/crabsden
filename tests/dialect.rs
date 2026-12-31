use crabsden::crate_target;
use std::fs;

#[test]
fn inherited_rust_keeps_drop_bounds_and_skips_native_runtime_rewrites() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("selected")).unwrap();
    fs::create_dir(src.join("bridge")).unwrap();
    fs::write(
        src.join("lib.rt"),
        "#![dialect(Rust)] pub mod selected { pub mod leaf; } pub mod bridge;",
    )
    .unwrap();
    fs::write(src.join("bridge.rs"), "pub mod native;").unwrap();
    let leaf = src.join("selected/leaf.rt");
    let bound = "pub fn retain<T: Drop>(_: T) {}";
    let native = format!("{bound}\npub fn pair() -> (u8, u8) {{ std::thread::join(|| 5, || 9) }}");
    fs::write(&leaf, bound).unwrap();
    fs::write(src.join("bridge/native.rt"), &native).unwrap();

    let translate = || crate_target::to_rust(dir.path(), "boundary", None);
    let package = translate().unwrap();
    assert_eq!(package.file("src/selected/leaf.rs").unwrap(), bound);
    let rust = package.file("src/bridge/native.rs").unwrap();
    assert!(rust.contains("fn retain<T>("));
    assert!(rust.contains("crate::__rr_threads::join"));
    assert!(
        package
            .file("src/lib.rs")
            .unwrap()
            .contains(".spawn_scoped(")
    );

    // The same native operation under a Rust ancestor must reach rustc as
    // written. Silently adding a scoped thread implementation would pass.
    fs::write(leaf, native).unwrap();
    assert_eq!(translate().unwrap_err().code, "rustc");
}
