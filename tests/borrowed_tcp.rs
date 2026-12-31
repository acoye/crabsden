#![cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "x86_64")))]
use crabsden::crate_target;
use std::fs;

const ENTRY: &str = r#"
#![dialect(Rust)]
use std::os::linux;
use std::os::fd::AsRawFd;
use std::net::{TcpListener,TcpStream};

fn as_number(s: &TcpStream)->u32 {
    u32::try_from(s.as_raw_fd()).unwrap_or(u32::MAX)
}

fn main() {
    let incoming = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(incoming.local_addr().unwrap()).unwrap();
    let (peer, _)=incoming.accept().unwrap();
    let handle=as_number(&client);
    let result=linux::setsockopt_linger(handle,1,13,&[0;8],8);
    let second=linux::setsockopt_linger(as_number(&peer),1,13,&[0;8],8);
    if result!=0 || second!=0 {std::process::exit(5);}
    drop(client);
}
"#;

#[test]
fn borrow_is_compiler_checked_and_the_adapter_is_bound_to_the_archive() {
    // Only link the original synthetic binary here. Never open a socket.
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    fs::write(&input, ENTRY).unwrap();
    let package = crate_target::preserve_rattle(&input, "borrowed", None).unwrap();
    let report = package.report().crate_target.as_ref().unwrap();
    assert!(report.unix_runtime);
    assert_eq!(report.files["main.rt"].borrowed_tcp_calls, Some(2));
    assert!(!report.files["main.rt"].linux_tcp_required);
    assert_eq!(report.rust_target, None);
    assert_eq!(report.files["main.rt"].socket_imports, None);
    let rust = package.file("src/main.rs").unwrap();
    assert!(!rust.contains("as_raw_fd") && !rust.contains("AsRawFd"));
    assert!(rust.contains("-> &TcpStream"));
    assert!(package.file("deps/crabsden_unix/src/linux.rs").is_none());
    let out = dir.path().join("output");
    package.publish(&out).unwrap();
    let restored = crate_target::restore_rattle(&out, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(ENTRY));
    fs::write(out.join("deps/crabsden_unix/src/lib.rs"), "// changed").unwrap();
    assert_eq!(
        crate_target::restore_rattle(&out, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );

    let escaped = ENTRY
        .replace("drop(client);", "")
        .replace("let result=", "drop(client); let result=");
    fs::write(&input, escaped).unwrap();
    let err = crate_target::to_rust(&input, "borrowed", None).unwrap_err();
    assert!(
        err.message.contains("borrowed") && err.message.contains("client"),
        "{err}"
    );
}

#[test]
#[cfg_attr(
    not(all(target_os = "linux", target_arch = "x86_64")),
    ignore = "requires the stable x86_64-unknown-linux-musl target"
)]
fn linux_diagnostics_cross_link_and_restore_with_their_target_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("main.rt");
    let source = ENTRY.replace(
        "drop(client);",
        r#"
        let mut bytes=[0;512];
        let mut size=512u32.to_le_bytes();
        let info=linux::getsockopt_tcp_info(handle,6,11,&mut bytes,&mut size);
        let mut pending=[0u8;4];
        if handle <= 0x7fff_ffff {
            let queued=linux::ioctl_tiocoutq(handle,0x5411,&mut pending);
            println!("{info} {queued}");
        }
        drop(client);
    "#,
    );
    fs::write(&input, &source).unwrap();
    let pkg = crate_target::preserve_rattle(&input, "queue", None).unwrap();
    let target = pkg.report().crate_target.as_ref().unwrap();
    assert_eq!(target.files["main.rt"].borrowed_tcp_calls, Some(4));
    assert!(target.files["main.rt"].linux_tcp_required);
    assert!(
        target
            .rust_target
            .as_deref()
            .unwrap()
            .starts_with("x86_64-unknown-linux-")
    );
    assert!(pkg.file("deps/crabsden_unix/src/diag.rs").is_some());
    let output = dir.path().join("output");
    pkg.publish(&output).unwrap();
    let restored = crate_target::restore_rattle(&output, None, false).unwrap();
    assert_eq!(restored.file("src/main.rt"), Some(source.as_str()));
    fs::write(output.join("deps/crabsden_unix/src/diag.rs"), "// changed").unwrap();
    assert_eq!(
        crate_target::restore_rattle(&output, None, false)
            .unwrap_err()
            .code,
        "rattle-receipt"
    );
}
