//! No Cargo execution is needed by the converter. The opt-in differential
//! check builds only these synthetic images against the cached library.
use crabsden::{modules::PngBackend, package::Package, project};
use std::{fs, path::Path, process::Command};

const MANIFEST: &str = include_str!("../runtime/png/Cargo.toml");
const LOCK: &str = include_str!("../runtime/png/Cargo.lock");
const SOURCE: &str = r#"
    use png::{BitDepth as Precision, ColorType as Palette, Encoder as Image};
    fn png(dst: &mut Vec<u8>, columns: u32, samples: &[u8]) {
        let mut stage = Image::new(dst, columns, 2);
        stage.set_depth(Precision::Sixteen);
        stage.set_color(Palette::Grayscale);
        let mut frame = stage.write_header().expect("bad dimensions");
        frame.write_image_data(samples).expect("bad pixels");
        frame.finish().unwrap();
    }
    pub fn render(columns: u32, samples: &[u8]) -> Vec<u8> {
        let mut out = vec![17, 18];
        png(&mut out, columns, samples);
        out
    }
"#;

fn fixture(root: &Path, source: &str) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("Cargo.lock"), LOCK).unwrap();
    fs::write(root.join("src/lib.rs"), source).unwrap();
}

fn convert(root: &Path, selected: &str) -> crabsden::Result<Package> {
    project::convert(root, "image", Some(selected), false, None)
}

#[test]
fn records_protocol_direct_callers_and_source_evidence() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    let package = convert(root, "render").unwrap();
    let evidence = package.report().resolution.as_ref().unwrap();
    assert_eq!(evidence.png_backend, Some(PngBackend::MinizOxide));
    let host = evidence.png_host.as_ref().unwrap();
    assert_eq!(host.functions, ["png".into(), "render".into()].into());
    assert_eq!(host.operations.len(), 6);
    assert!(host.operations.contains("png::Writer::finish"));
    assert!(host.operations.contains("png::Encoder::set_depth"));
    assert!(host.test_scenario.is_none());
    assert!(evidence.sources.contains_key(Path::new("Cargo.lock")));
    assert!(evidence.sources.contains_key(Path::new("Cargo.toml")));
    assert_eq!(
        host.rust_backend_sha256,
        package.report().artifacts["adapters/png/src/bridge.rs"]
    );
    assert_eq!(package.file("adapters/png/Cargo.lock").unwrap(), LOCK);
    assert!(!package.file("src/lib.rt").unwrap().contains("::png"));
    assert_eq!(
        project::convert(root, "image", Some("render"), true, None)
            .unwrap_err()
            .code,
        "totality-png"
    );
    fixture(root, &SOURCE.replace("Image::new", "png::Encoder::new"));
    convert(root, "png").unwrap();
}

#[test]
fn refuses_missing_edges_checksum_changes_and_unreviewed_features() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    for bad in [
        LOCK.replace("60769b8b", "60769b8c"),
        LOCK.replace("01a7799f", "01a77990"),
        LOCK.replace("miniz_oxide 0.8.9", "miniz_oxide 0.9.1"),
        LOCK.replace(" \"png\",", ""),
        format!("{LOCK}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['png']\n"),
    ] {
        assert_ne!(bad, LOCK);
        fs::write(root.join("Cargo.lock"), bad).unwrap();
        assert!(convert(root, "render").is_err());
    }
    fixture(root, SOURCE);
    for bad in [
        MANIFEST.replace("=0.18.1", "0.17"),
        format!("{MANIFEST}\n[features]\nextra=['png/unstable']\n"),
        MANIFEST.replace("\"=0.18.1\"", "{ version='0.18', default-features=false }"),
    ] {
        fs::write(root.join("Cargo.toml"), bad).unwrap();
        assert!(convert(root, "render").is_err());
    }
}

#[test]
fn refuses_partial_sequences_shadowing_and_opaque_calls() {
    let temp = tempfile::tempdir().unwrap();
    for bad in [
        SOURCE.replace("frame.finish().unwrap();", ""),
        SOURCE.replace("frame.finish()", "other.finish()"),
        SOURCE.replace("stage.set_color", "stage.set_filter"),
        SOURCE.replace("Palette::Grayscale", "Precision::Eight"),
        SOURCE.replace("Image::new", "Image::new::<u8>"),
        SOURCE.replace("let mut frame", "let stage = replaced(); let mut frame"),
        SOURCE.replace("let mut stage", "let __crabsden_png = (); let mut stage"),
        SOURCE.replace(
            "let mut stage = Image::new",
            "let constructor = Image::new; let mut stage = constructor",
        ),
        SOURCE.replace(
            "png(&mut out, columns, samples);",
            "let callback = png; callback(&mut out, columns, samples);",
        ),
        format!("mod png {{}}\n{SOURCE}"),
        format!("trait Override {{ fn set_depth(&self, x: png::BitDepth); }}\n{SOURCE}"),
        format!("use unknown::Override as _;\n{SOURCE}"),
        format!("macro_rules! png {{ () => {{}} }}\n{SOURCE}"),
    ] {
        fixture(temp.path(), &bad);
        assert!(convert(temp.path(), "render").is_err(), "{bad}");
    }
}

const SCENARIO: &str = r#"
    use std::fs::File;
    #[test]
    fn write_samples() {
        for value in [19u8, 41] {
            let mut image = png::Encoder::new(File::create("tile.png").unwrap(), 1, 1);
            image.set_color(png::ColorType::GrayscaleAlpha);
            let mut pixels = image.write_header().unwrap();
            pixels.write_image_data(&[value, 255]).unwrap();
            pixels.finish().unwrap();
        }
        assert!(std::fs::read("tile.png").unwrap().len() > 8);
    }
"#;

#[test]
fn ordinary_file_writer_test_becomes_explicit_callable_scenario() {
    let temp = tempfile::tempdir().unwrap();
    fixture(temp.path(), SCENARIO);
    let package = convert(temp.path(), "write_samples").unwrap();
    let host = package
        .report()
        .resolution
        .as_ref()
        .unwrap()
        .png_host
        .as_ref()
        .unwrap();
    assert_eq!(host.test_scenario.as_deref(), Some("write_samples"));
    assert!(package.report().test_harness.is_none());
    for attr in ["#[ignore]", "#[should_panic]", "#[cfg(unix)]"] {
        fixture(
            temp.path(),
            &SCENARIO.replace("#[test]", &format!("#[test] {attr}")),
        );
        assert!(convert(temp.path(), "write_samples").is_err());
    }
}

fn zlib_fixture(root: &Path) {
    let manifest = format!("{MANIFEST}\nflate2 = {{version = '1', features = ['zlib-rs']}}\n");
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::write(
        root.join("Cargo.lock"),
        LOCK.replace(" \"png\",", " \"flate2\",\n \"png\","),
    )
    .unwrap();
}

#[test]
fn feature_unification_selects_the_right_backend_or_fails_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    zlib_fixture(root);
    let package = convert(root, "render").unwrap();
    assert_eq!(
        package.report().resolution.as_ref().unwrap().png_backend,
        Some(PngBackend::ZlibRs)
    );
    assert_eq!(
        package.file("adapters/png/Cargo.toml").unwrap(),
        include_str!("../runtime/png/Cargo.zlib-rs.toml")
    );
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    for bad in [
        manifest.replace("zlib-rs", "zlib"),
        manifest.replace("flate2 =", "alias ="),
        format!("{manifest}\n[features]\nextra=['flate2/zlib']\n"),
    ] {
        fs::write(root.join("Cargo.toml"), bad).unwrap();
        assert!(convert(root, "render").is_err());
    }
    fixture(root, SOURCE);
    let lock =
        format!("{LOCK}\n[[package]]\nname='other'\nversion='1.0.0'\ndependencies=['flate2']\n");
    fs::write(root.join("Cargo.lock"), lock).unwrap();
    assert!(convert(root, "render").is_err());
}

fn run_companion(root: &Path) {
    let result = Command::new(env!("CARGO"))
        .args(["test", "--offline", "--locked", "--quiet"])
        .current_dir(root)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", root.join("target"))
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&result.stdout);
    assert!(
        result.status.success() && output.contains("running 1 test"),
        "{output} {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
#[ignore = "requires the cached runtime/png lockfile dependencies"]
fn compares_real_png_bytes_and_failures_against_original_calls() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fixture(root, SOURCE);
    let test = r#"
        use crabsden_png::{render, CrabsdenPng018};
        fn failure(op: impl FnOnce() -> Vec<u8> + std::panic::UnwindSafe) -> String {
            let error = std::panic::catch_unwind(op).unwrap_err();
            *error.downcast::<String>().unwrap()
        }
        #[test]
        fn compare() {
            for n in [1, 3, 257, 2048] {
                let samples: Vec<_> = (0..n*4).map(|i| (i*3) as u8).collect();
                let expected = original::render(n, &samples);
                assert_eq!(&expected[2..10], b"\x89PNG\r\n\x1a\n");
                assert_eq!(expected, render(n, &samples, CrabsdenPng018));
            }
            for (n, bytes) in [(0, 0), (1, 3), (2, 9)] {
                let samples = vec![0; bytes];
                assert_eq!(failure(|| original::render(n, &samples)),
                    failure(|| render(n, &samples, CrabsdenPng018)));
            }
        }
    "#;
    for backend in ["miniz", "zlib"] {
        if backend == "zlib" {
            zlib_fixture(root);
        }
        let out = root.join(backend);
        convert(root, "render").unwrap().publish(&out).unwrap();
        let adapter = out.join("adapters/png");
        fs::create_dir(adapter.join("tests")).unwrap();
        fs::write(
            adapter.join("tests/check.rs"),
            format!("mod original {{ {SOURCE} }}\n{test}"),
        )
        .unwrap();
        run_companion(&adapter);
    }

    fixture(root, SCENARIO);
    convert(root, "write_samples")
        .unwrap()
        .publish(&root.join("test"))
        .unwrap();
    let adapter = root.join("test/adapters/png");
    run_companion(&adapter);
    assert_eq!(
        &fs::read(adapter.join("tile.png")).unwrap()[..8],
        b"\x89PNG\r\n\x1a\n"
    );
}
