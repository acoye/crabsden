#![cfg(any(target_os = "linux", target_os = "macos"))]
use crabsden_unix::linux;
use std::{
    net::UdpSocket,
    os::fd::AsRawFd,
    time::{Duration, Instant},
};

const NONBLOCK: u32 = 0x800;
const CLOEXEC: u32 = 0x80000;
const DONTWAIT: u32 = 0x40;
const SIZE: [u8; 4] = 128u32.to_le_bytes();
const FILL: u8 = 0x5d;

struct Socket(u32);

impl Drop for Socket {
    fn drop(&mut self) {
        assert_eq!(linux::close(self.0), 0);
    }
}

fn owned(value: isize) -> Socket {
    Socket(u32::try_from(value).unwrap_or_else(|_| panic!("descriptor failure {value}")))
}

fn retry(mut op: impl FnMut() -> isize) -> isize {
    let start = Instant::now();
    loop {
        let n = op();
        if n != -11 {
            return n;
        }
        assert!(start.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn check_bytes(buf: &[u8], size: &[u8], expected: &[u8]) {
    assert_eq!(size, (expected.len() as u32).to_le_bytes());
    assert_eq!(&buf[..expected.len()], expected);
    assert!(buf[expected.len()..].iter().all(|byte| *byte == FILL));
}

fn local(family: u32, kind: u32, protocol: u32) -> (Socket, Vec<u8>) {
    let socket = owned(linux::socket(family, kind, protocol));
    let mut addr = vec![0; if family == 2 { 16 } else { 28 }];
    addr[0] = family as u8;
    if family == 2 {
        addr[4..8].copy_from_slice(&[127, 0, 0, 1]);
    } else {
        addr[23] = 1;
    }
    assert_eq!(linux::bind(socket.0, Some(&addr), addr.len() as u32), 0);
    let mut buf = [FILL; 128];
    let mut size = SIZE;
    assert_eq!(linux::getsockname(socket.0, &mut buf, &mut size), 0);
    assert_ne!(&buf[2..4], &[0, 0]);
    addr[2..4].copy_from_slice(&buf[2..4]);
    check_bytes(&buf, &size, &addr);
    buf.fill(FILL);
    size = SIZE;
    assert_eq!(
        linux::getsockopt_type(socket.0, 1, 3, &mut buf, &mut size),
        0
    );
    check_bytes(&buf, &size, &(kind & 0xf).to_le_bytes());
    (socket, addr)
}

#[test]
fn accepts_both_forms_and_preserves_output_tail() {
    let (listener, addr) = local(2, 1 | NONBLOCK | CLOEXEC, 6);
    let mut buf = [FILL; 128];
    let mut size = SIZE;
    assert_eq!(linux::listen(listener.0, 2), 0);
    assert_eq!(linux::accept(listener.0, &mut buf, &mut size), -11);
    assert_eq!((buf, size), ([FILL; 128], SIZE));

    let (first, peer) = local(2, 1, 0);
    assert_eq!(linux::connect(first.0, Some(&addr), 16), 0);
    assert_eq!(linux::accept(listener.0, &mut buf[..127], &mut size), -22);
    let accepted = owned(retry(|| linux::accept(listener.0, &mut buf, &mut size)));
    check_bytes(&buf, &size, &peer);
    assert_eq!(linux::write(accepted.0, b"x"), 1);
    let mut data = [FILL; 4];
    assert_eq!(
        retry(|| linux::recvfrom_no_address(first.0, &mut data, DONTWAIT, 0)),
        1
    );
    assert_eq!(data, [b'x', FILL, FILL, FILL]);

    let (second, _) = local(2, 1, 0);
    assert_eq!(linux::connect(second.0, Some(&addr), 16), 0);
    assert_eq!(linux::accept4_no_address(listener.0, 0, 1, 0), -22);
    assert_eq!(linux::accept4_no_address(listener.0, 0, 0, 1), -22);
    let accepted = owned(retry(|| {
        linux::accept4_no_address(listener.0, 0, 0, NONBLOCK | CLOEXEC)
    }));
    assert_eq!(linux::recvfrom_no_address(accepted.0, &mut data, 0, 0), -11);
    assert_eq!(linux::sendto(second.0, b"z", 0x4000, None, 0), 1);
    assert_eq!(
        retry(|| linux::recvfrom_no_address(accepted.0, &mut data, 0, 0)),
        1
    );
    assert_eq!(data, [b'z', FILL, FILL, FILL]);
}

#[test]
fn datagrams_preserve_peek_and_address_for_both_ip_versions() {
    for family in [2, 10] {
        let (receiver, addr) = local(family, 2 | NONBLOCK, 0);
        let (sender, peer) = local(family, 2, 17);
        let len = addr.len() as u32;
        let mut data = [FILL; 8];
        let mut buf = [FILL; 128];
        let mut size = SIZE;
        assert_eq!(
            linux::recvfrom(receiver.0, &mut data, 0, &mut buf, &mut size),
            -11
        );
        assert_eq!((data, buf, size), ([FILL; 8], [FILL; 128], SIZE));
        assert_eq!(linux::sendto(sender.0, b"three", 0, Some(&addr), len), 5);
        assert_eq!(
            linux::recvfrom(receiver.0, &mut data, 0, &mut buf, &mut [1; 4]),
            -22
        );
        assert_eq!(linux::recvfrom_no_address(receiver.0, &mut data, 0, 1), -22);
        assert_eq!(
            retry(|| linux::recvfrom_no_address(receiver.0, &mut data[..2], 2, 0)),
            2
        );
        assert_eq!(&data[..2], b"th");
        assert_eq!(
            retry(|| linux::recvfrom(receiver.0, &mut data, 0, &mut buf, &mut size)),
            5
        );
        check_bytes(&buf, &size, &peer);
        assert_eq!(&data[..5], b"three");
        assert_eq!(data[5..], [FILL; 3]);
        assert_eq!(linux::connect(sender.0, Some(&addr), len), 0);
        assert_eq!(linux::sendto(sender.0, b"", 0, None, 0), 0);
        assert_eq!(
            retry(|| linux::recvfrom_no_address(receiver.0, &mut data, 0, 0)),
            0
        );
        assert_eq!(&data[..5], b"three");
    }
}

#[test]
fn invalid_arguments_do_not_mutate_outputs_or_close_foreign_descriptors() {
    let other = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    let foreign = other.as_raw_fd() as u32;
    assert_eq!(linux::close(foreign), -9);
    assert_eq!(linux::write(foreign, b""), -9);
    assert_ne!(other.local_addr().unwrap().port(), 0);
    assert_eq!(linux::close(u32::MAX), -9);
    assert_eq!(linux::socket(0, 1, 0), -97);
    assert_eq!(linux::socket(10, 2, 6), -93);
    assert_eq!(linux::socket(2, 1 | 0x400, 0), -22);
    let (bound, addr) = local(2, 2, 0);
    let socket = owned(linux::socket(2, 2, 0));
    let fd = socket.0;
    assert_eq!(linux::bind(fd, Some(&addr), 16), -98);
    assert_eq!(linux::bind(fd, Some(&addr), 15), -22);
    assert_eq!(linux::bind(fd, None, 0), -22);
    assert_eq!(linux::connect(fd, Some(&[10; 3]), 3), -22);
    assert_eq!(linux::connect(fd, Some(&[10, 0, 0, 0]), 4), -22);
    assert_eq!(linux::sendto(fd, b"_", 0, None, 16), -22);
    assert_eq!(linux::sendto(fd, b"_", 0, Some(&addr), 17), -22);
    assert_eq!(linux::sendto(fd, b"_", u32::MAX, Some(&addr), 16), -95);
    let mut buf = [FILL; 128];
    let mut size = SIZE;
    assert_eq!(linux::recvfrom_no_address(fd, &mut buf, u32::MAX, 0), -95);
    assert_eq!(
        linux::getsockopt_type(bound.0, 1, 99, &mut buf, &mut size),
        -92
    );
    assert_eq!(linux::getsockname(fd, &mut buf, &mut size[..3]), -22);
    assert_eq!(linux::getsockname(foreign, &mut buf, &mut size), -9);
    assert_eq!((buf, size), ([FILL; 128], SIZE));
}
