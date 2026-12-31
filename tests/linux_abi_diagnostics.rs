//! Exercise the translation boundary only. None of these calls is run.
use crabsden::{Diagnostic, crate_target};
use std::fs;

fn rejected(source: &str) -> Diagnostic {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("lib.rt");
    fs::write(&input, source).unwrap();
    let error = crate_target::to_rust(&input, "probe", None).unwrap_err();
    assert_eq!(fs::read_to_string(input).unwrap(), source);
    error
}

#[test]
fn counts_only_direct_calls_and_coalesces_aliases_in_source_order() {
    let error = rejected(
        r#"
use std::os::linux::{self as kernel, pipe as create, statmount as query};
#[unconfined]
fn acquire() {
    let mut buffer = [0; 8];
    let _ = create(&mut buffer);
    let _ = kernel::write(42, b"private argument");
    let _ = stringify!(kernel::listmount());
    let _ = "kernel::msgsnd()";
    // kernel::msgrcv()
}
#[unconfined]
fn inspect() {
    let _ = query(&[0; 128], &mut [0; 512], 512, 0, 128);
    let _ = ::std::os::linux::pipe(&mut [0; 8]);
    let _ = kernel::fcntl_getfd(42, 1);
    let _ = kernel::statmount(&[0; 128], &mut [0; 512], 512, 0, 128);
}
"#,
    );
    assert_eq!(error.code, "linux-abi");
    let message = error.message;
    assert!(message.starts_with("std::os::linux::pipe "));
    assert!(message.contains("5 direct call sites for 3 unsupported operations"));
    assert!(message.contains("pipe (2), statmount (2), fcntl_getfd (1)"));
    assert!(message.contains("write binding requires a socket"));
    for hidden in [
        "create(",
        "query(",
        "listmount",
        "msgsnd",
        "msgrcv",
        "private argument",
    ] {
        assert!(!message.contains(hidden), "{message}");
    }
}

#[test]
fn repeated_one_operation_and_bounded_inventory() {
    let repeated =
        rejected("use std::os::linux as l; fn f(){ l::pipe(&mut [0; 8]); l::pipe(&mut [0; 8]); }");
    assert_eq!(repeated.code, "linux-abi");
    assert!(
        repeated
            .message
            .contains("2 direct call sites for 1 unsupported operation.")
    );
    assert!(repeated.message.contains("pipe (2)"));
    assert!(!repeated.message.contains("write binding"));

    let mut source = format!(
        "use std::os::linux; fn f() {{ linux::{}();",
        "z".repeat(4096)
    );
    for n in 0..40 {
        source.push_str(&format!("linux::future{n}();"));
    }
    source.push_str("linux::future0(); }");
    let error = rejected(&source);
    assert_eq!(error.code, "linux-abi");
    assert!(
        error
            .message
            .contains("42 direct call sites for 41 unsupported operations")
    );
    assert!(error.message.contains("future0 (2)"));
    assert!(error.message.contains("9 more"));
    assert!(!error.message.contains("future39"));
    assert!(error.message.len() < 1024);
}

#[test]
fn ambiguity_and_external_handle_errors_keep_precedence() {
    for source in [
        "use std::os::linux; mod nested {} fn f(){linux::pipe(); linux::tee();}",
        "use std::os::linux; fn f(){linux::socket(2,1,0); linux::pipe(); other.as_raw_fd();}",
        "use std::os::linux; fn f(){linux::getsockopt_tcp_info(other.as_raw_fd()); linux::pipe();}",
    ] {
        let error = rejected(source);
        assert_eq!(error.code, "linux-socket", "{error}");
        assert!(!error.message.contains("direct call sites"));
    }
}
