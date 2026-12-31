#![cfg(any(target_os = "linux", target_os = "macos"))]
use crabsden_unix::*;
use rustix::fs;
const WORKING_DIR: u32 = (-100i32) as u32;
use std::os::unix::ffi::OsStrExt;

fn name(p: &std::path::Path) -> Vec<u8> {
    let mut name = p.as_os_str().as_bytes().to_vec();
    name.push(0);
    name
}

#[test]
fn revoked_stream_and_bad_duplicate_never_close_host_streams() {
    assert_eq!(close(0), 0);
    assert_eq!(close(0), -9);
    assert_eq!(read(0, &mut []), -9);
    assert_eq!(dup2(2, 7), 7);
    assert_eq!(dup2(0, 7), -9);
    assert_eq!(dup2(2, u32::MAX), -9);
    assert_eq!(dup2(7, 7), 7);
    assert_eq!(write(7, b""), 0);
    assert_eq!(close(7), 0);
    assert_eq!(close(7), -9);
    let mut entry = [7, 0, 0, 0, 1, 0, 0, 0];
    assert_eq!(poll(&mut entry, 1, 0), 1);
    assert_eq!(entry[6], 32);
    assert_eq!(poll(&mut entry, 1, 0), -22);
    assert!(fs::fstat(std::io::stdin()).is_ok());
}

#[test]
fn real_file_aliases_share_position_and_report_linux_fields() {
    let mut parent = std::env::temp_dir();
    parent.push(format!("process-check-{}", std::process::id()));
    std::fs::create_dir(&parent).unwrap();
    let source = parent.join("source");
    let after = parent.join("after");
    let link = parent.join("link");
    std::fs::write(&source, b"abcde").unwrap();
    std::os::unix::fs::symlink("after", &link).unwrap();
    assert_eq!(
        renameat2(WORKING_DIR, &name(&source), WORKING_DIR, &name(&after), 0),
        0
    );
    assert_eq!(open(&name(&source), 0, 0), -2);
    let fd = u32::try_from(openat(WORKING_DIR, &name(&after), 0x100, 0)).unwrap();
    assert_eq!(dup2(fd, 8), 8);
    let mut status = [0xff; 144];
    assert_eq!(fstat(8, &mut status), 0);
    assert_eq!(status[25] & 0xf0, 0x80);
    assert_eq!(&status[48..56], &5_i64.to_le_bytes());
    assert_eq!(&status[120..], &[0; 24]);
    let mut info = [8, 0, 0, 0, 1, 0, 0, 0];
    assert_eq!(poll(&mut info, 1, 0), 1);
    assert_eq!(info[6], 1);
    let mut data = [0; 3];
    assert_eq!(read(fd, &mut data), 3);
    assert_eq!(&data, b"abc");
    assert_eq!(close(fd), 0);
    assert_eq!(read(8, &mut data), 2);
    assert_eq!(&data, b"dec");
    assert_eq!(close(8), 0);
    assert_eq!(readlink(&name(&link), &mut data, 3), 3);
    assert_eq!(&data, b"aft");
    std::fs::remove_file(link).unwrap();
    std::fs::remove_file(after).unwrap();
    std::fs::remove_dir(parent).unwrap();
}

#[test]
fn malformed_requests_leave_output_untouched() {
    let mut status = [0xab; 144];
    assert_eq!(fstat(u32::MAX, &mut status), -9);
    assert_eq!(fstat(0, &mut status[1..]), -22);
    assert_eq!(poll(&mut status, 1, 0), -22);
    assert_eq!(readlink(b"bad", &mut status, 144), -22);
    assert_eq!(readlink(b"name\0", &mut status, 145), -22);
    assert_eq!(open(b"bad\0path\0", 0, 0), -22);
    assert_eq!(open(b"path\0", 1, 0), -22);
    assert_eq!(openat(1, b"path\0", 0, 0), -22);
    assert_eq!(status, [0xab; 144]);
}

#[test]
fn time_identity_and_null_request_checks() {
    let mut remaining = [0xa5; 16];
    assert_eq!(nanosleep(Some(&[0; 16]), Some(&mut remaining)), 0);
    assert_eq!(remaining, [0xa5; 16]);
    assert_eq!(nanosleep(Some(&[0; 15]), None), -22);
    assert_eq!(nanosleep(Some(&[255; 16]), None), -22);
    assert_eq!(nanosleep(None, None), -14);
    assert_eq!(clock_nanosleep(1, 1, Some(&[0; 16]), None), 0);
    assert_eq!(clock_nanosleep(1, 0, Some(&[0; 16]), None), -22);
    assert!(sched_getattr(1, None, 0, 0) < 0);
    assert_eq!(getpid(), std::process::id() as isize);
    assert!(gettid() > 0);
}
