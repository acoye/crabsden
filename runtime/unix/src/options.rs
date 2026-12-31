//! Linux socket option numbers and little-endian wire values.
#![cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "x86_64")))]
use super::{Output, call};
use rustix::{
    io::{self, Errno},
    net::sockopt,
};
use std::time::Duration;

const SOL_SOCKET: u32 = 1;
const SOL_TCP: u32 = 6;
const SOL_IPV6: u32 = 41;

fn check(actual: (u32, u32), expected: (u32, u32)) -> io::Result<()> {
    if actual != expected {
        return Err(Errno::NOPROTOOPT);
    }
    Ok(())
}

fn word(value: Option<&[u8]>, size: u32) -> io::Result<u32> {
    if !(4..=i32::MAX as u32).contains(&size) {
        return Err(Errno::INVAL);
    }
    let bytes = value.ok_or(Errno::FAULT)?;
    if bytes.len() != size as usize {
        return Err(Errno::INVAL);
    }
    Ok(u32::from_le_bytes(
        *bytes.first_chunk().ok_or(Errno::INVAL)?,
    ))
}

macro_rules! scalar {
    ($get:ident, $set:ident, $key:expr, $reader:expr, $writer:expr) => {
        pub fn $get(fd: u32, level: u32, option: u32, value: &mut [u8], size: &mut [u8]) -> isize {
            call(fd, |socket| {
                check((level, option), $key)?;
                let out = Output::new(value, size)?;
                let word: u32 = ($reader)(socket)?;
                out.set(&word.to_le_bytes());
                Ok(0)
            })
        }

        pub fn $set(fd: u32, level: u32, option: u32, value: Option<&[u8]>, size: u32) -> isize {
            call(fd, |socket| {
                check((level, option), $key)?;
                ($writer)(socket, word(value, size)?)?;
                Ok(0)
            })
        }
    };
}

scalar!(
    getsockopt_sndbuf,
    setsockopt_sndbuf,
    (SOL_SOCKET, 7),
    |fd| sockopt::socket_send_buffer_size(fd).map(|size| size as u32),
    |fd, size| sockopt::set_socket_send_buffer_size(fd, size as usize)
);
scalar!(
    getsockopt_rcvbuf,
    setsockopt_rcvbuf,
    (SOL_SOCKET, 8),
    |fd| sockopt::socket_recv_buffer_size(fd).map(|size| size as u32),
    |fd, size| sockopt::set_socket_recv_buffer_size(fd, size as usize)
);
scalar!(
    getsockopt_reuseport,
    setsockopt_reuseport,
    (SOL_SOCKET, 15),
    |fd| sockopt::socket_reuseport(fd).map(u32::from),
    |fd, on| sockopt::set_socket_reuseport(fd, on != 0)
);

// Linux TCP keepalive options are expressed in whole seconds or probes.
fn seconds(value: u32) -> io::Result<Duration> {
    match value {
        1..=32767 => Ok(Duration::from_secs(value.into())),
        _ => Err(Errno::INVAL),
    }
}
scalar!(
    getsockopt_keepidle,
    setsockopt_keepidle,
    (SOL_TCP, 4),
    |fd| sockopt::tcp_keepidle(fd).map(|time| time.as_secs() as u32),
    |fd, value| sockopt::set_tcp_keepidle(fd, seconds(value)?)
);
scalar!(
    getsockopt_keepintvl,
    setsockopt_keepintvl,
    (SOL_TCP, 5),
    |fd| sockopt::tcp_keepintvl(fd).map(|time| time.as_secs() as u32),
    |fd, value| sockopt::set_tcp_keepintvl(fd, seconds(value)?)
);
scalar!(
    getsockopt_keepcnt,
    setsockopt_keepcnt,
    (SOL_TCP, 6),
    sockopt::tcp_keepcnt,
    |fd, count| match count {
        1..=127 => sockopt::set_tcp_keepcnt(fd, count),
        _ => Err(Errno::INVAL),
    }
);

scalar!(
    getsockopt_ipv6_unicast_hops,
    setsockopt_ipv6_unicast_hops,
    (SOL_IPV6, 16),
    |fd| sockopt::ipv6_unicast_hops(fd).map(u32::from),
    |fd, hops| match hops {
        u32::MAX => sockopt::set_ipv6_unicast_hops(fd, None),
        0..=255 => sockopt::set_ipv6_unicast_hops(fd, Some(hops as u8)),
        _ => Err(Errno::INVAL),
    }
);
scalar!(
    getsockopt_ipv6_multicast_hops,
    setsockopt_ipv6_multicast_hops,
    (SOL_IPV6, 18),
    sockopt::ipv6_multicast_hops,
    |fd, hops| match hops {
        u32::MAX | 0..=255 => sockopt::set_ipv6_multicast_hops(fd, hops),
        _ => Err(Errno::INVAL),
    }
);
scalar!(
    getsockopt_ipv6_v6only,
    setsockopt_ipv6_v6only,
    (SOL_IPV6, 26),
    |fd| sockopt::ipv6_v6only(fd).map(u32::from),
    |fd, on| sockopt::set_ipv6_v6only(fd, on != 0)
);

pub fn getsockopt_linger(
    fd: u32,
    level: u32,
    option: u32,
    value: &mut [u8],
    size: &mut [u8],
) -> isize {
    call(fd, |socket| {
        check((level, option), (SOL_SOCKET, 13))?;
        let out = Output::new(value, size)?;
        let mut bytes = [0; 8];
        if let Some(duration) = sockopt::socket_linger(socket)? {
            bytes[..4].copy_from_slice(&1u32.to_le_bytes());
            bytes[4..].copy_from_slice(&(duration.as_secs() as u32).to_le_bytes());
        }
        out.set(&bytes);
        Ok(0)
    })
}

pub fn setsockopt_linger(fd: u32, level: u32, option: u32, value: &[u8], size: u32) -> isize {
    call(fd, |socket| {
        check((level, option), (SOL_SOCKET, 13))?;
        if size != 8 || value.len() != 8 {
            return Err(Errno::INVAL);
        }
        // The source contract only permits disabling linger or abortive close.
        let enabled = value[..4] != [0; 4];
        if enabled && value[4..] != [0; 4] {
            return Err(Errno::INVAL);
        }
        sockopt::set_socket_linger(socket, enabled.then_some(Duration::ZERO))?;
        Ok(0)
    })
}
