//! Exercise real, unbound sockets without connecting or transmitting.
#![cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "x86_64")))]
use crabsden_unix::linux::*;

type Getter = fn(u32, u32, u32, &mut [u8], &mut [u8]) -> isize;
type Setter = fn(u32, u32, u32, Option<&[u8]>, u32) -> isize;

fn open(kind: u32) -> u32 {
    u32::try_from(socket(10, kind, 0)).expect("IPv6 socket")
}

fn read<const N: usize>(fd: u32, level: u32, option: u32, get: Getter) -> [u8; N] {
    let mut value = [0x9b; 128];
    let mut size = 128u32.to_le_bytes();
    assert_eq!(get(fd, level, option, &mut value, &mut size), 0);
    assert_eq!(u32::from_le_bytes(size), N as u32);
    assert!(value[N..].iter().all(|&b| b == 0x9b));
    value[..N].try_into().unwrap()
}

fn roundtrip(fd: u32, key: (u32, u32), get: Getter, set: Setter, input: u32, expected: u32) {
    let (level, option) = key;
    assert_eq!(set(fd, level, option, Some(&input.to_le_bytes()), 4), 0);
    assert_eq!(read::<4>(fd, level, option, get), expected.to_le_bytes());
}

#[test]
fn keepalive_timers_and_probe_count_keep_their_own_values() {
    let fd = open(1);
    roundtrip(
        fd,
        (6, 4),
        getsockopt_keepidle,
        setsockopt_keepidle,
        300,
        300,
    );
    roundtrip(fd, (6, 5), getsockopt_keepintvl, setsockopt_keepintvl, 7, 7);
    roundtrip(fd, (6, 6), getsockopt_keepcnt, setsockopt_keepcnt, 3, 3);
    for (option, set, too_big) in [
        (4, setsockopt_keepidle as Setter, 32768),
        (5, setsockopt_keepintvl, 32768),
        (6, setsockopt_keepcnt, 128),
    ] {
        for bad in [0u32, too_big, u32::MAX] {
            assert_eq!(set(fd, 6, option, Some(&bad.to_le_bytes()), 4), -22);
        }
    }
    assert_eq!(
        read::<4>(fd, 6, 4, getsockopt_keepidle),
        300u32.to_le_bytes()
    );
    assert_eq!(close(fd), 0);
}

#[test]
fn ipv6_hops_and_switches_roundtrip_without_binding() {
    let fd = open(2);
    roundtrip(
        fd,
        (41, 16),
        getsockopt_ipv6_unicast_hops,
        setsockopt_ipv6_unicast_hops,
        27,
        27,
    );
    roundtrip(
        fd,
        (41, 18),
        getsockopt_ipv6_multicast_hops,
        setsockopt_ipv6_multicast_hops,
        6,
        6,
    );
    roundtrip(
        fd,
        (41, 26),
        getsockopt_ipv6_v6only,
        setsockopt_ipv6_v6only,
        3,
        1,
    );
    roundtrip(
        fd,
        (1, 15),
        getsockopt_reuseport,
        setsockopt_reuseport,
        3,
        1,
    );
    roundtrip(
        fd,
        (1, 15),
        getsockopt_reuseport,
        setsockopt_reuseport,
        0,
        0,
    );
    for (option, set) in [
        (16, setsockopt_ipv6_unicast_hops as Setter),
        (18, setsockopt_ipv6_multicast_hops),
    ] {
        for bad in [256u32, u32::MAX - 1] {
            assert_eq!(set(fd, 41, option, Some(&bad.to_le_bytes()), 4), -22);
        }
        assert_eq!(set(fd, 41, option, Some(&u32::MAX.to_le_bytes()), 4), 0);
    }
    assert_eq!(close(fd), 0);
}

#[test]
fn buffers_report_the_host_allocation() {
    let fd = open(1);
    for (option, get, set) in [
        (7, getsockopt_sndbuf as Getter, setsockopt_sndbuf as Setter),
        (8, getsockopt_rcvbuf, setsockopt_rcvbuf),
    ] {
        assert_eq!(set(fd, 1, option, Some(&16384u32.to_le_bytes()), 4), 0);
        let capacity = u32::from_le_bytes(read(fd, 1, option, get));
        assert!(capacity > 0);
        #[cfg(target_os = "linux")]
        {
            assert_eq!(set(fd, 1, option, Some(&[0; 4]), 4), 0);
            let least = u32::from_le_bytes(read(fd, 1, option, get));
            assert!(least > 0 && least <= capacity);
        }
    }
    assert_eq!(close(fd), 0);
}

#[test]
fn linger_is_two_words_and_cannot_enable_a_blocking_timeout() {
    let fd = open(1);
    assert_eq!(read::<8>(fd, 1, 13, getsockopt_linger), [0; 8]);
    assert_eq!(
        setsockopt_linger(fd, 1, 13, &[1, 0, 0, 0, 0, 0, 0, 0], 8),
        0
    );
    assert_eq!(read::<8>(fd, 1, 13, getsockopt_linger), 1u64.to_le_bytes());
    assert_eq!(
        setsockopt_linger(fd, 1, 13, &[1, 0, 0, 0, 1, 0, 0, 0], 8),
        -22
    );
    assert_eq!(setsockopt_linger(fd, 1, 13, &[0; 7], 8), -22);
    assert_eq!(
        setsockopt_linger(fd, 1, 13, &[0, 0, 0, 0, 9, 0, 0, 0], 8),
        0
    );
    assert_eq!(read::<8>(fd, 1, 13, getsockopt_linger), [0; 8]);
    assert_eq!(close(fd), 0);
}

#[test]
fn invalid_arguments_do_not_change_either_buffer_or_the_socket() {
    let fd = open(1);
    roundtrip(
        fd,
        (6, 4),
        getsockopt_keepidle,
        setsockopt_keepidle,
        300,
        300,
    );
    for (arg, len, error) in [
        (Some(&[1, 0, 0][..]), 3, -22),
        (Some(&[0][..]), 4, -22),
        (None, 0, -22),
        (None, 4, -14),
    ] {
        assert_eq!(setsockopt_keepidle(fd, 6, 4, arg, len), error);
    }
    assert_eq!(setsockopt_keepidle(fd, 1, 4, Some(&[3, 0, 0, 0]), 4), -92);
    assert_eq!(
        setsockopt_keepidle(u32::MAX, 6, 4, Some(&[3, 0, 0, 0]), 4),
        -9
    );
    for (key, opt, len, error) in [
        (fd, 5, 128, -92),
        (fd, 4, 5, -22),
        (fd, 4, u32::MAX, -22),
        (u32::MAX, 4, 128, -9),
    ] {
        let mut size = len.to_le_bytes();
        let mut value = [0x55; 128];
        assert_eq!(
            getsockopt_keepidle(key, 6, opt, &mut value, &mut size),
            error
        );
        assert_eq!(size, len.to_le_bytes());
        assert_eq!(value, [0x55; 128]);
    }
    let mut value = [0xab; 128];
    let mut size = 128u32.to_le_bytes();
    assert_eq!(
        getsockopt_keepidle(fd, 6, 4, &mut value, &mut size[..3]),
        -22
    );
    assert_eq!(
        getsockopt_keepidle(fd, 6, 4, &mut value[..127], &mut size),
        -22
    );
    let udp = open(2);
    assert!(getsockopt_keepidle(udp, 6, 4, &mut value, &mut size) < 0);
    assert_eq!(close(udp), 0);
    assert_eq!(value, [0xab; 128]);
    assert_eq!(size, 128u32.to_le_bytes());
    assert_eq!(
        read::<4>(fd, 6, 4, getsockopt_keepidle),
        300u32.to_le_bytes()
    );
    assert_eq!(close(fd), 0);
}
