//! Operations on a borrowed std::net::TcpStream. This module has no raw
//! descriptor entry points, registration, duplication or ownership transfer.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "macos", all(target_os = "linux", target_arch = "x86_64")))]
#[cfg(target_os = "linux")]
use rustix::io;
use rustix::{io::Errno, net::sockopt};
use std::{net::TcpStream, time::Duration};

fn errno(error: Errno) -> isize {
    #[cfg(target_os = "linux")]
    return -(error.raw_os_error() as isize);
    #[cfg(target_os = "macos")]
    match error {
        Errno::NOPROTOOPT => -92,
        Errno::NOTSOCK => -88,
        Errno::NOTSUP | Errno::OPNOTSUPP => -95,
        Errno::NOBUFS => -105,
        Errno::AGAIN => -11,
        _ if (1..=34).contains(&error.raw_os_error()) => -(error.raw_os_error() as isize),
        _ => -5,
    }
}

#[cfg(target_os = "linux")]
fn output(value: &mut [u8], size: &mut [u8], read: impl FnOnce() -> io::Result<u32>) -> isize {
    if value.len() != 128 || size != 128u32.to_le_bytes() {
        return errno(Errno::INVAL);
    }
    match read() {
        Ok(word) => {
            value[..4].copy_from_slice(&word.to_le_bytes());
            size.copy_from_slice(&4u32.to_le_bytes());
            0
        }
        Err(error) => errno(error),
    }
}

#[cfg(target_os = "linux")]
mod options {
    use super::*;
    use nix::{
        getsockopt_impl, libc, setsockopt_impl, sockopt_impl,
        sys::socket::{getsockopt, setsockopt},
    };

    // Linux UAPI TCP_RTO_MAX_MS and TCP_RTO_MIN_US. Both transfer exactly
    // one native 32-bit integer. The pinned nix macro's GetStruct checks
    // returned length before reading it; all u32 bit patterns are valid.
    // No source input picks a binding's level, option, storage or size.
    const MAX_MS: i32 = 44;
    const MIN_US: i32 = 45;
    // The integer payload may carry bits beyond the boolean switch.
    sockopt_impl!(
        QuickAck,
        SetOnly,
        libc::IPPROTO_TCP,
        libc::TCP_QUICKACK,
        u32
    );
    sockopt_impl!(MaxMs, Both, libc::IPPROTO_TCP, MAX_MS, u32);
    sockopt_impl!(MinUs, Both, libc::IPPROTO_TCP, MIN_US, u32);

    pub(super) fn convert(error: nix::errno::Errno) -> Errno {
        // nix maps unknown errors to zero, which is not a valid rustix errno.
        Errno::from_io_error(&error.into()).unwrap_or(Errno::IO)
    }

    pub(super) fn read(s: &TcpStream, key: u32) -> io::Result<u32> {
        match key {
            12 => sockopt::tcp_quickack(s).map(u32::from),
            18 => sockopt::tcp_user_timeout(s),
            44 => getsockopt(s, MaxMs).map_err(convert),
            45 => getsockopt(s, MinUs).map_err(convert),
            _ => Err(Errno::NOPROTOOPT),
        }
    }

    pub(super) fn write(s: &TcpStream, key: u32, n: u32) -> io::Result<()> {
        match key {
            12 => setsockopt(s, QuickAck, &n).map_err(convert),
            18 => sockopt::set_tcp_user_timeout(s, n),
            44 => setsockopt(s, MaxMs, &n).map_err(convert),
            45 => setsockopt(s, MinUs, &n).map_err(convert),
            _ => Err(Errno::NOPROTOOPT),
        }
    }
}

macro_rules! option {
    ($get:ident,$set:ident,$number:literal) => {
        #[cfg(target_os = "linux")]
        pub fn $get(
            s: &TcpStream,
            level: u32,
            key: u32,
            value: &mut [u8],
            size: &mut [u8],
        ) -> isize {
            if (level, key) != (6, $number) {
                return errno(Errno::NOPROTOOPT);
            }
            output(value, size, || options::read(s, key))
        }
        #[cfg(target_os = "linux")]
        pub fn $set(s: &TcpStream, level: u32, key: u32, value: Option<&[u8]>, size: u32) -> isize {
            if (level, key) != (6, $number) {
                return errno(Errno::NOPROTOOPT);
            }
            if !(4..=i32::MAX as u32).contains(&size) {
                return errno(Errno::INVAL);
            }
            let Some(bytes) = value else {
                return errno(Errno::FAULT);
            };
            if bytes.len() != size as usize {
                return errno(Errno::INVAL);
            }
            let Some(word) = bytes.first_chunk() else {
                return errno(Errno::INVAL);
            };
            options::write(s, key, u32::from_le_bytes(*word)).map_or_else(errno, |()| 0)
        }
    };
}
option!(getsockopt_quickack, setsockopt_quickack, 12);
option!(getsockopt_user_timeout, setsockopt_user_timeout, 18);
option!(getsockopt_rto_max_ms, setsockopt_rto_max_ms, 44);
option!(getsockopt_rto_min_us, setsockopt_rto_min_us, 45);

pub fn setsockopt_linger(s: &TcpStream, level: u32, key: u32, value: &[u8], size: u32) -> isize {
    if (level, key) != (1, 13) {
        return errno(Errno::NOPROTOOPT);
    }
    if value.len() != 8 || size != 8 {
        return errno(Errno::INVAL);
    }
    let enabled = value[..4] != [0; 4];
    if enabled && value[4..] != [0; 4] {
        return errno(Errno::INVAL);
    }
    sockopt::set_socket_linger(s, enabled.then_some(Duration::ZERO)).map_or_else(errno, |()| 0)
}

#[cfg(target_os = "linux")]
pub fn prctl_set_name(command: u32, name: &[u8]) -> isize {
    if command != 15 {
        return errno(Errno::INVAL);
    }
    let Ok(value) = std::ffi::CStr::from_bytes_with_nul(name) else {
        return errno(Errno::INVAL);
    };
    rustix::thread::set_name(value).map_or_else(errno, |()| 0)
}

#[cfg(target_os = "linux")]
pub fn prctl_get_name(command: u32, name: &mut [u8]) -> isize {
    if command != 16 || name.len() != 16 {
        return errno(Errno::INVAL);
    }
    match rustix::thread::name() {
        Ok(value) => {
            let bytes = value.as_bytes_with_nul();
            name.fill(0);
            name[..bytes.len()].copy_from_slice(bytes);
            0
        }
        Err(error) => errno(error),
    }
}

#[cfg(target_os = "linux")]
mod diag;

#[cfg(target_os = "linux")]
fn snapshot<'a>(s: &TcpStream, buffer: &'a mut [u8]) -> io::Result<diag::Snapshot<'a>> {
    use nix::{getsockopt_impl, libc, sockopt_impl, sys::socket::getsockopt};
    use rustix::net::{
        AddressFamily, RecvFlags, SendFlags, SocketFlags, SocketType,
        netlink::{SOCK_DIAG, SocketAddrNetlink},
        recvfrom, sendto, socket_with,
    };

    // SO_COOKIE always returns one u64. The pinned getter checks the
    // exact length. Never look up a stream by its reusable tuple alone.
    sockopt_impl!(Cookie, GetOnly, libc::SOL_SOCKET, libc::SO_COOKIE, u64);
    let cookie = getsockopt(s, Cookie).map_err(options::convert)?;
    let convert = |e| Errno::from_io_error(&e).unwrap_or(Errno::IO);
    let req = diag::request(
        s.local_addr().map_err(convert)?,
        s.peer_addr().map_err(convert)?,
        cookie,
    )?;
    let channel = socket_with(
        AddressFamily::NETLINK,
        SocketType::DGRAM,
        SocketFlags::CLOEXEC,
        Some(SOCK_DIAG),
    )?;
    let kernel = SocketAddrNetlink::new(0, 0);
    sockopt::set_socket_timeout(
        &channel,
        sockopt::Timeout::Recv,
        Some(Duration::from_secs(1)),
    )?;
    if sendto(&channel, &req, SendFlags::DONTWAIT, &kernel)? != req.len() {
        return Err(Errno::IO);
    }
    let (copied, total, sender) = recvfrom(&channel, &mut *buffer, RecvFlags::TRUNC)?;
    if copied != total {
        return Err(Errno::MSGSIZE);
    }
    if sender.and_then(|addr| SocketAddrNetlink::try_from(addr).ok()) != Some(kernel) {
        return Err(Errno::PROTO);
    }
    diag::response(&req, &buffer[..copied])
}

#[cfg(target_os = "linux")]
pub fn getsockopt_tcp_info(
    s: &TcpStream,
    level: u32,
    key: u32,
    value: &mut [u8],
    size: &mut [u8],
) -> isize {
    if (level, key) != (6, 11) {
        return errno(Errno::NOPROTOOPT);
    }
    if value.len() != 512 || size != 512u32.to_le_bytes() {
        return errno(Errno::INVAL);
    }
    match snapshot(s, &mut [0; 8192]) {
        Ok(data) => {
            let len = data.info.len().min(value.len());
            value[..len].copy_from_slice(&data.info[..len]);
            size.copy_from_slice(&(len as u32).to_le_bytes());
            0
        }
        Err(error) => errno(error),
    }
}

#[cfg(target_os = "linux")]
pub fn ioctl_tiocoutq(s: &TcpStream, command: u32, count: &mut [u8]) -> isize {
    if command != 0x5411 || count.len() != 4 {
        return errno(Errno::INVAL);
    }
    match snapshot(s, &mut [0; 8192]) {
        Ok(data) => {
            count.copy_from_slice(&data.queued);
            0
        }
        Err(error) => errno(error),
    }
}
