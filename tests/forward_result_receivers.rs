use crabsden::{checks, forward, to_rattle, to_rust};

fn compile(source: &str) {
    let rt = to_rattle(source, "lookup", Some("run"), false, None).unwrap();
    checks::compile(to_rust(rt.file("src/lib.rt").unwrap(), "lookup").unwrap()).unwrap();
}

const RECORD: &str = r#"
    use core::time::Duration as Span;
    struct Sample { period: Span }
    type Outcome<T> = std::result::Result<T, u8>;
    fn read(n: u64) -> Outcome<Sample> {
        Ok(Sample { period: Span::from_secs(n) })
    }
    fn run() -> Outcome<u128> {
        let sample = read(3)?;
        Ok(sample.period.as_nanos())
    }
"#;

#[test]
fn fallible_local_record_uses_its_declared_success_field() {
    compile(RECORD);
    compile(
        &RECORD
            .replace("Outcome<Sample>", "Result<Sample, u8>")
            .replace("read(3)", "self::read(3)"),
    );
    for bad in [
        RECORD.replace("Result<T, u8>", "Result<u8, T>"),
        RECORD.replace("Result<T, u8>", "Result<Option<T>, u8>"),
        RECORD.replace("std::result::Result<T, u8>", "Option<T>"),
        RECORD.replace("Outcome<Sample>", "Outcome<u8>"),
        RECORD.replace("Outcome<Sample>", "Outcome<Sample, u8>"),
        RECORD.replace("period: Span }", "period: u64 }"),
        RECORD.replace("fn read(n", "async fn read(n"),
        RECORD.replace("fn read(n", "fn read<Sample>(n"),
        RECORD.replace("let sample =", "let read = |_| None; let sample ="),
        RECORD.replace("read(3)?", "read(3)"),
        RECORD.replace("read(3)?", "read(3, 4)?"),
        RECORD.replace("read(3)?", "read::<u8>(3)?"),
        RECORD.replace("read(3)?;", "read(3)?; let sample = 4;"),
        RECORD.replace("as_nanos()", "as_nanos(1)"),
        format!("trait Other {{fn as_nanos(&self);}} {RECORD}"),
        format!(
            "enum Result<T, E> {{ A(T), B(E) }} {}",
            RECORD.replace("std::result::Result", "Result")
        ),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}

#[test]
fn location_lookup_must_be_unshadowed_and_successfully_unwrapped() {
    let source = r#"
        use std::env::current_dir as location;
        fn run() -> std::io::Result<bool> {
            let root = location()?;
            Ok(root.join("stamp").is_file())
        }"#;
    compile(source);
    compile(&source.replace("location()?", "std::env::current_exe()?"));
    let selected = forward::lower(source, Some("run"), false).unwrap();
    let review = selected.obligations.join(" ");
    assert!(review.contains("path lookup") && review.contains("unconfined filesystem"));
    assert!(forward::lower(source, Some("run"), true).is_err());
    for bad in [
        source.replace("location()?", "location()"),
        source.replace("location()?", "location(1)?"),
        source.replace("location()?", "location::<u8>()?"),
        source.replace("let root", "let location = || None; let root"),
        source.replace("fn run()", "fn run(location: fn() -> Option<u8>)"),
        source.replace("location()?;", "location()?; let root = 4;"),
        source
            .replace("fn run()", "fn run<std>()")
            .replace("location()?", "std::env::current_dir()?"),
        format!("trait Other {{fn join(&self);}} {source}"),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}
