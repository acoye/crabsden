#![cfg(unix)]

use crabsden::crate_target;
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

fn binary(source: &str, module: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input/src");
    fs::create_dir_all(&input).unwrap();
    fs::write(input.join("main.rt"), source).unwrap();
    if let Some(module) = module {
        fs::write(input.join("sink.rt"), module).unwrap();
    }
    let package = crate_target::to_rust(&input.join("main.rt"), "stream_demo", None).unwrap();
    let root = package.file("src/main.rs").unwrap();
    assert_eq!(root.matches("mod __rr_stdio {").count(), 1);
    assert!(!root.contains("::io::*"));
    let output = dir.path().join("out");
    package.publish(&output).unwrap();
    let restored = crate_target::to_rattle(&output, "stream_demo", false, None).unwrap();
    assert!(
        restored
            .report()
            .crate_target
            .as_ref()
            .unwrap()
            .round_trip_compiler
            .is_some()
    );
    let build = Command::new(env!("CARGO"))
        .current_dir(output)
        .env("RUSTUP_TOOLCHAIN", "stable")
        .env("CARGO_TARGET_DIR", dir.path().join("target"))
        .args(["build", "--offline", "--locked", "--quiet"])
        .output()
        .unwrap();
    assert!(build.status.success(), "{build:?}");
    dir
}

fn run(dir: &tempfile::TempDir, input: &[u8], stdout: Stdio) -> Output {
    let mut child = Command::new(dir.path().join("target/debug/stream_demo"))
        .stdin(Stdio::piped())
        .stdout(stdout)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    output
}

#[test]
fn session_wrappers_preserve_raw_lines_and_leave_standard_descriptors_open() {
    let dir = binary(
        r#"use ::std::fs::logged::{Scanner as Reader, Printer};
use std::io::{self as host, BufRead, BufReader, Write, stdin_session, StdoutSession as Output};
fn print(mut output: Output) {
    let n = output.write(&[251]).unwrap();
    assert_eq!(n, 1);
    output.end();
}
fn main() {
    let mut input = BufReader::new(Reader::new(stdin_session()));
    let mut output = Printer::new(host::stdout_session());
    let mut bytes = Vec::new();
    input.read_until(10, &mut bytes).unwrap();
    input.into_inner().into_inner().end();
    assert_eq!(output.write(&[]).unwrap(), 0);
    output.write_all(&bytes).unwrap();
    output.flush().unwrap();
    output.into_inner().end();
    print(::std::io::stdout_session());
}"#,
        None,
    );
    for (input, expected) in [
        (&[][..], &[251][..]),
        (&[0, 255, 10, 7], &[0, 255, 10, 251]),
        (&[9, 4], &[9, 4, 251]),
    ] {
        assert_eq!(run(&dir, input, Stdio::piped()).stdout, expected);
    }
}

#[test]
fn child_session_and_shadowed_paths_remain_distinct() {
    let dir = binary(
        r#"mod sink;
mod std { pub mod io { pub fn stdout_session() -> u8 { 61 } } }
fn main() { sink::emit(std::io::stdout_session()); }"#,
        Some(
            r#"use ::std::io::{self, Write};
pub fn emit(n: u8) {
    let mut output = ::std::fs::logged::Printer::new(io::stdout_session());
    output.write_all(&[n]).unwrap();
    output.into_inner().end();
}"#,
        ),
    );
    assert_eq!(run(&dir, &[], Stdio::piped()).stdout, [61]);
}

#[test]
fn logged_unix_files_preserve_offsets_errors_and_short_reads() {
    let dir = binary(
        "mod sink; fn main() { sink::check(); }",
        Some(
            r#"use ::std::fs::{File, OpenOptions};
use std::fs::logged::{Logged as Access};
pub fn check() {
    let mut f = OpenOptions::new().create_new(true).read(true).write(true).open("data").unwrap();
    assert_eq!(f.write(&[33, 44, 55]).unwrap(), 3);
    Access::sync_data(&mut f).unwrap();
    assert_eq!(f.write_at(&[99], 1).unwrap(), 1);
    assert_eq!(f.position().unwrap(), 3);
    let mut buf = [0; 5];
    assert_eq!(f.read_at(&mut buf, 1).unwrap(), 2);
    assert_eq!(buf, [99, 55, 0, 0, 0]);
    assert_eq!(f.position().unwrap(), 3);
    assert_eq!(f.read(&mut buf).unwrap(), 0);
    assert_eq!(f.seek_to(0).unwrap(), 0);
    assert_eq!(f.read(&mut buf).unwrap(), 3);
    assert_eq!(buf, [33, 99, 55, 0, 0]);
    Access::set_len(&mut f, 2usize).unwrap();
    assert_eq!(f.seek_to_end().unwrap(), 2);
    assert_eq!(Access::metadata(&mut f).unwrap().len(), 2);
    Access::sync_all(&mut f).unwrap();
    drop(f);
    let mut reader = File::open("data").unwrap();
    assert!(reader.write(&[66]).is_err());
}"#,
        ),
    );
    let out = Command::new(dir.path().join("target/debug/stream_demo"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(dir.path().join("data")).unwrap(), [33, 99]);
}

#[test]
fn logged_close_consumes_the_owner_and_forwards_the_os_result() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rt");
    fs::write(
        &path,
        "use std::fs::logged::Logged;
         pub fn finish(f: std::fs::File) -> std::io::Result<usize> { f.close() }",
    )
    .unwrap();
    let package = crate_target::to_rust(&path, "closing", None).unwrap();
    let rust = package.file("src/lib.rs").unwrap();
    assert_eq!(rust.matches("::crabsden_unix::close(self)").count(), 1);
    fs::write(
        &path,
        "pub fn finish(f: std::fs::File) -> std::io::Result<()> {
            f.close()?;
            f.sync_all()
        }",
    )
    .unwrap();
    let err = crate_target::to_rust(&path, "closing", None).unwrap_err();
    assert_eq!(err.code, "rustc", "{err:?}");
    assert!(err.message.contains("moved"), "{err:?}");
}

#[test]
fn byte_arguments_and_logged_files_work_together() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("lib.rt");
    fs::write(
        &path,
        r#"use std::env::{self, Args};
        use std::fs::{File as Handle, OpenOptions as Builder};
        use std::fs::logged::Logged;
        fn take(words: &mut Args) -> Option<&[u8]> { words.next_bytes() }
        pub fn store() -> std::io::Result<usize> {
            let mut words = env::args();
            let _ = words.next_bytes();
            let data = take(&mut words).unwrap();
            let mut settings = Builder::new();
            settings.write(true).create_new(true);
            let mut dest = settings.open("entry")?;
            let size = dest.write(data)?;
            Logged::sync_all(&mut dest)?;
            dest.close()?;
            Handle::rename("entry", "latest")?;
            Ok(size)
        }"#,
    )
    .unwrap();
    let package = crate_target::to_rust(&path, "archive", None).unwrap();
    let rust = package.file("src/lib.rs").unwrap();
    assert!(rust.contains("::crabsden_unix::close(self)"));
    assert!(rust.contains("::std::fs::rename"));
    assert!(rust.contains("__rr_environment::Args"));
}

#[test]
fn path_calls_preserve_replacement_and_failure_without_a_close_dependency() {
    let dir = binary(
        r#"use ::std::fs::File as Entry;
        fn check() -> std::io::Result<()> {
            std::fs::write("prior", b"before")?;
            std::fs::write("next", b"after")?;
            Entry::rename("next", "prior")?;
            let absent = Entry::remove("next").unwrap_err();
            Entry::remove("discard")?;
            if absent.kind() != std::io::ErrorKind::NotFound { return Err(absent); }
            Ok(())
        }
        fn main() { check().unwrap(); }"#,
        None,
    );
    let source = fs::read_to_string(dir.path().join("out/src/main.rs")).unwrap();
    assert!(!source.contains("crabsden_unix"));
    fs::write(dir.path().join("discard"), b"obsolete").unwrap();
    let out = Command::new(dir.path().join("target/debug/stream_demo"))
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(fs::read(dir.path().join("prior")).unwrap(), b"after");
    assert!(!dir.path().join("next").exists());
    assert!(!dir.path().join("discard").exists());
}

#[test]
fn ending_a_session_moves_the_handle() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("main.rt");
    fs::write(
        &src,
        "fn main() { let mut s = std::io::stdout_session(); s.end(); s.write(&[2]); }",
    )
    .unwrap();
    let err = crate_target::to_rust(&src, "moved", None).unwrap_err();
    assert_eq!(err.code, "rustc", "{err:?}");
    assert!(err.message.contains("moved"), "{err:?}");
}

#[test]
fn mixed_errno_groups_keep_every_standard_member_and_module_alias() {
    let dir = binary(
        r#"pub use ::std::io::{self as host, Cursor, Read as Source, Errno as RawError, ErrorKind};
fn code(err: RawError) -> ErrorKind { host::Error::from(err).kind() }
fn main() {
    let mut c = Cursor::new([7u8, 8, 9]);
    let mut chunk = [0; 3];
    Source::read_exact(&mut c, &mut chunk).unwrap();
    let _ = host::sink();
    let _ = code(RawError(1));
    host::write_all(1, &chunk).unwrap();
}"#,
        None,
    );
    assert_eq!(run(&dir, &[], Stdio::piped()).stdout, [7, 8, 9]);
}

#[test]
fn copies_binary_input_across_modules_and_separates_stderr() {
    let dir = binary(
        r#"use std::io::{self, Errno};
mod sink;
const SOURCE: u32 = 0;
fn pump() -> Result<(), Errno> {
    let mut bytes = [0; 31];
    loop {
        let n = io::read(SOURCE, &mut bytes)?;
        if n == 0 { return Ok(()); }
        sink::send(&bytes[..n])?;
    }
}
fn main() {
    pump().unwrap();
    ::std::io::write_all(2u32, &[0, 255, 0]).unwrap();
}"#,
        Some(
            r#"use std::io::Errno;
const DEST: u32 = 1u32;
pub fn send(mut data: &[u8]) -> Result<(), Errno> {
    while !data.is_empty() {
        let n = std::io::write(DEST, data)?;
        assert!(n > 0);
        data = &data[n..];
    }
    Ok(())
}"#,
        ),
    );
    for input in [vec![], (0..=255).cycle().take(769).collect()] {
        let output = run(&dir, &input, Stdio::piped());
        assert_eq!(output.stdout, input);
        assert_eq!(output.stderr, [0, 255, 0]);
    }
}

#[test]
fn private_helpers_forward_only_proven_standard_streams() {
    let dir = binary(
        r#"use std::io::{self, Errno, IoSlice};
mod sink;
const DATA: u32 = 1;
const NOTICE: u32 = 2;
fn pull(source: u32, chunk: &mut [u8]) -> Result<usize, Errno> {
    io::read(source, chunk)
}
fn send(target: u32, chunk: &[u8]) {
    io::write(target, &[255]).unwrap();
    io::write_all(target, chunk).unwrap();
    io::write_vectored(target, &[IoSlice::new(&[0, 254])]).unwrap();
}
fn main() {
    let mut chunk = [0; 4];
    let n = pull(0, &mut chunk).unwrap();
    send(DATA, &chunk[..n]);
    send(NOTICE, sink::tag());
    send(1u32, &[]);
}"#,
        Some("pub fn tag() -> &'static [u8] { &[128, 13] }"),
    );
    let output = run(&dir, &[0, 255, 1, 200], Stdio::piped());
    assert_eq!(output.stdout, [255, 0, 255, 1, 200, 0, 254, 255, 0, 254]);
    assert_eq!(output.stderr, [255, 128, 13, 0, 254]);
}

#[test]
fn refuses_unknown_or_escaping_callers_and_shadowed_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    let helper = "fn emit(fd: u32) { std::io::write_all(fd, b\"x\").unwrap(); }";
    let reject = |source: &str| {
        fs::write(src.join("main.rt"), source).unwrap();
        let err = crate_target::to_rust(dir.path(), "unknown_stream", None).unwrap_err();
        assert_eq!(err.code, "stdio", "{source}: {err:?}");
    };
    for extra in [
        "emit(0);",
        "emit(3);",
        "emit(1 + 1);",
        "let other = 1; emit(other);",
        "let alias = emit; alias(2);",
        "let _ = &emit;",
        "self::emit(2);",
        "let emit = |_: u32| {}; emit(2);",
        "invoke!(emit, 1);",
        "opaque!();",
    ] {
        reject(&format!("{helper} fn main() {{ emit(1); {extra} }}"));
    }
    reject(&format!("{helper} fn main() {{}}"));
    reject(&format!("pub(crate) {helper} fn main() {{ emit(1); }}"));
    reject(&format!(
        "{} fn main() {{ emit(1); }}",
        helper.replace("fd:", "mut fd:")
    ));
    reject(&format!(
        "{} fn main() {{ emit(1); }}",
        helper.replace("{ std", "{ let fd = 9; std")
    ));
    for sibling in [
        "pub fn bad() { super::emit(3); }",
        "use super::emit as alias; pub fn bad() { alias(3); }",
        "use super::*; pub fn bad() { emit(3); }",
        "pub fn bad() { hidden!(); }",
    ] {
        fs::write(src.join("sink.rt"), sibling).unwrap();
        reject(&format!("{helper} mod sink; fn main() {{ emit(1); }}"));
    }
}

#[test]
fn preserves_raw_error_numbers_on_read_only_stdout() {
    let dir = binary(
        r#"use std::io as streams;
fn main() {
    let err: streams::Errno = streams::write(1, &[10]).unwrap_err();
    let streams::Errno(code) = err;
    let also: streams::Error = err.into();
    assert_eq!(also.raw_os_error(), Some(i32::from(code)));
    assert_eq!(code, 9);
    let all = streams::write_all(1, &[11]).unwrap_err();
    assert_eq!(all.raw_os_error(), Some(9));
    streams::write_all(1, &[]).unwrap();
}"#,
        None,
    );
    let file = fs::File::open(dir.path().join("input/src/main.rt")).unwrap();
    run(&dir, &[], file.into());
}

#[test]
fn vectored_io_keeps_empty_pieces_and_the_1024_segment_limit() {
    let dir = binary(
        r#"use std::io::{self, IoSlice, IoSliceMut};
fn main() {
    let mut left = [0u8; 2];
    let mut right = [0u8; 2];
    let mut bufs = [IoSliceMut::new(&mut left), IoSliceMut::new(&mut []), IoSliceMut::new(&mut right)];
    let n = io::read_vectored(0, &mut bufs).unwrap();
    assert_eq!(n, 4);
    let mut out = vec![IoSlice::new(&[]); 1024];
    out.push(IoSlice::new(b"not in prefix"));
    let empty = io::write_vectored(1, &out).unwrap();
    assert_eq!(empty, 0);
    out[0] = IoSlice::new(&right);
    out[1023] = IoSlice::new(&left);
    let n = io::write_vectored(1, &out).unwrap();
    assert_eq!(n, 4);
}"#,
        None,
    );
    let output = run(&dir, &[0, 127, 128, 255], Stdio::piped());
    assert_eq!(output.stdout, [128, 255, 0, 127]);
}
