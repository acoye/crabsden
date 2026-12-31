#![cfg(any(target_os = "linux", target_os = "macos"))]
use crabsden_unix::{close, fcntl_dupfd, pipe, read, write};

fn pair() -> (u32, u32) {
    let mut bytes = [0xff; 8];
    assert_eq!(pipe(&mut bytes), 0);
    (
        u32::from_le_bytes(bytes[..4].try_into().unwrap()),
        u32::from_le_bytes(bytes[4..].try_into().unwrap()),
    )
}

#[test]
fn duplicate_uses_first_free_slot_and_last_writer_controls_eof() {
    let (r, w) = pair();
    assert_eq!((r, w), (3, 4));
    assert_eq!(fcntl_dupfd(w, 0, 9), 9);
    assert_eq!(fcntl_dupfd(w, 0, 9), 10);
    assert_eq!(close(w), 0);
    assert_eq!(write(w, b"gone"), -9);
    assert_eq!(write(9, b"one"), 3);
    assert_eq!(write(10, b"!"), 1);
    assert_eq!(close(9), 0);
    assert_eq!(close(10), 0);
    let mut data = [0; 8];
    assert_eq!(read(r, &mut data), 4);
    assert_eq!(&data[..4], b"one!");
    assert_eq!(read(r, &mut data), 0);
    let (next_r, next_w) = pair();
    assert_eq!((next_r, next_w), (4, 5));
    assert_eq!(close(r), 0);
    assert_eq!(read(r, &mut data), -9);
    assert_eq!(close(next_r), 0);
    assert_eq!(close(next_w), 0);
}

#[test]
fn malformed_buffers_and_duplicate_requests_do_not_consume_slots() {
    let mut data = [0x55; 9];
    assert_eq!(pipe(&mut data[..7]), -22);
    assert_eq!(pipe(&mut data), -22);
    assert_eq!(data, [0x55; 9]);
    let (r, w) = pair();
    assert_eq!((r, w), (3, 4));
    assert_eq!(fcntl_dupfd(15, 0, 5), -9);
    assert_eq!(fcntl_dupfd(r, 1, 5), -22);
    assert_eq!(fcntl_dupfd(w, 0, u32::MAX), -22);
    assert_eq!(fcntl_dupfd(r, 0, 3), 5);
    assert_eq!(close(r), 0);
    assert_eq!(write(w, b"x"), 1);
    assert_eq!(close(w), 0);
    assert_eq!(read(5, &mut data), 1);
    assert_eq!(data[0], b'x');
    assert_eq!(close(5), 0);
}
