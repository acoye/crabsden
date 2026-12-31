//! Linux x86-64 socket calls over host IPv4 and IPv6 TCP/UDP sockets.
//! Only descriptors created here can be used, even by write and close.
use rustix::{
    io::{self, Errno},
    net::{self, AddressFamily, RecvFlags, SendFlags, SocketAddrAny, SocketFlags, SocketType},
};
use std::{
    collections::BTreeMap,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6},
    os::fd::{AsRawFd, OwnedFd},
    sync::{Arc, Mutex},
};

static SOCKETS: Mutex<BTreeMap<u32, Arc<OwnedFd>>> = Mutex::new(BTreeMap::new());

pub(super) fn lookup(fd: u32) -> Result<Arc<OwnedFd>, isize> {
    SOCKETS
        .lock()
        .map_err(|_| -5isize)?
        .get(&fd)
        .cloned()
        .ok_or(-9)
}

#[cfg(target_os = "linux")]
pub(super) fn errno(e: Errno) -> isize {
    -(e.raw_os_error() as isize)
}

// Darwin assigns different numbers to would-block and most network errors.
// Do not pass an unrecognized host error off as an unrelated Linux error.
#[cfg(target_os = "macos")]
pub(super) fn errno(e: Errno) -> isize {
    match e {
        Errno::AGAIN => -11,
        Errno::DEADLK => -35,
        Errno::NOSYS => -38,
        Errno::PROTO => -71,
        Errno::OVERFLOW => -75,
        Errno::NOTSOCK => -88,
        Errno::DESTADDRREQ => -89,
        Errno::MSGSIZE => -90,
        Errno::PROTOTYPE => -91,
        Errno::NOPROTOOPT => -92,
        Errno::PROTONOSUPPORT => -93,
        Errno::SOCKTNOSUPPORT => -94,
        Errno::NOTSUP | Errno::OPNOTSUPP => -95,
        Errno::PFNOSUPPORT => -96,
        Errno::AFNOSUPPORT => -97,
        Errno::ADDRINUSE => -98,
        Errno::ADDRNOTAVAIL => -99,
        Errno::NETDOWN => -100,
        Errno::NETUNREACH => -101,
        Errno::NETRESET => -102,
        Errno::CONNABORTED => -103,
        Errno::CONNRESET => -104,
        Errno::NOBUFS => -105,
        Errno::ISCONN => -106,
        Errno::NOTCONN => -107,
        Errno::SHUTDOWN => -108,
        Errno::TOOMANYREFS => -109,
        Errno::TIMEDOUT => -110,
        Errno::CONNREFUSED => -111,
        Errno::HOSTDOWN => -112,
        Errno::HOSTUNREACH => -113,
        Errno::ALREADY => -114,
        Errno::INPROGRESS => -115,
        Errno::DQUOT => -122,
        Errno::CANCELED => -125,
        _ if (1..=34).contains(&e.raw_os_error()) => -(e.raw_os_error() as isize),
        _ => -5,
    }
}

fn call(fd: u32, op: impl FnOnce(&OwnedFd) -> io::Result<isize>) -> isize {
    match lookup(fd) {
        Ok(socket) => op(&socket).unwrap_or_else(errno),
        Err(error) => error,
    }
}

pub fn close(fd: u32) -> isize {
    let Ok(mut sockets) = SOCKETS.lock() else {
        return -5;
    };
    let Some(socket) = sockets.remove(&fd) else {
        return -9;
    };
    drop(sockets);
    // Concurrent operations retain ownership until their syscall returns.
    // In that case the last operation will drop the descriptor.
    match Arc::into_inner(socket) {
        None => 0,
        Some(socket) => nix::unistd::close(socket)
            .map_or_else(|e| errno(Errno::from_raw_os_error(e as i32)), |()| 0),
    }
}

const NONBLOCK: u32 = 0x800;
const CLOEXEC: u32 = 0x80000;

fn flags(bits: u32) -> io::Result<SocketFlags> {
    if bits & !(NONBLOCK | CLOEXEC) != 0 {
        return Err(Errno::INVAL);
    }
    #[cfg(target_os = "linux")]
    {
        let mut flags = SocketFlags::empty();
        flags.set(SocketFlags::NONBLOCK, bits & NONBLOCK != 0);
        flags.set(SocketFlags::CLOEXEC, bits & CLOEXEC != 0);
        Ok(flags)
    }
    #[cfg(target_os = "macos")]
    Ok(SocketFlags::empty())
}

fn register(socket: OwnedFd, bits: u32) -> io::Result<isize> {
    // Darwin lacks accept4 and socket creation flags. Set the modes before
    // publishing the descriptor, including clearing inherited nonblocking.
    #[cfg(target_os = "macos")]
    {
        io::ioctl_fionbio(&socket, bits & NONBLOCK != 0)?;
        if bits & CLOEXEC != 0 {
            io::fcntl_setfd(&socket, io::FdFlags::CLOEXEC)?;
        }
        net::sockopt::set_socket_nosigpipe(&socket, true)?;
    }
    #[cfg(target_os = "linux")]
    let _ = bits;
    let fd = socket.as_raw_fd() as u32;
    SOCKETS
        .lock()
        .map_err(|_| Errno::IO)?
        .insert(fd, Arc::new(socket));
    Ok(fd as isize)
}

pub fn socket(family: u32, kind: u32, protocol: u32) -> isize {
    let domain = match family {
        2 => AddressFamily::INET,
        10 => AddressFamily::INET6,
        _ => return -97,
    };
    let ty = match (kind & 0xf, protocol) {
        (1, 0 | 6) => SocketType::STREAM,
        (2, 0 | 17) => SocketType::DGRAM,
        (1 | 2, _) => return -93,
        _ => return -94,
    };
    let bits = kind & !0xf;
    flags(bits)
        .and_then(|f| net::socket_with(domain, ty, f, None))
        .and_then(|s| register(s, bits))
        .unwrap_or_else(errno)
}

// Address family and scope ID use Linux little-endian layout. Port,
// address and IPv6 flow information are in network order.
fn address(bytes: Option<&[u8]>, len: u32) -> io::Result<SocketAddr> {
    let bytes = bytes.ok_or(Errno::INVAL)?;
    if bytes.len() != len as usize || !(4..=128).contains(&len) {
        return Err(Errno::INVAL);
    }
    let port = u16::from_be_bytes([bytes[2], bytes[3]]);
    match u16::from_le_bytes([bytes[0], bytes[1]]) {
        2 if len >= 16 => Ok(SocketAddr::new(
            Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]).into(),
            port,
        )),
        10 if len >= 24 => {
            let flow = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
            let mut ip = [0; 16];
            ip.copy_from_slice(&bytes[8..24]);
            let scope = match bytes.get(24..28) {
                Some([a, b, c, d]) => u32::from_le_bytes([*a, *b, *c, *d]),
                _ => 0,
            };
            Ok(SocketAddrV6::new(Ipv6Addr::from(ip), port, flow, scope).into())
        }
        2 | 10 => Err(Errno::INVAL),
        _ => Err(Errno::AFNOSUPPORT),
    }
}

pub fn bind(fd: u32, bytes: Option<&[u8]>, len: u32) -> isize {
    call(fd, |socket| {
        net::bind(socket, &address(bytes, len)?)?;
        Ok(0)
    })
}

pub fn connect(fd: u32, bytes: Option<&[u8]>, len: u32) -> isize {
    call(fd, |socket| {
        net::connect(socket, &address(bytes, len)?)?;
        Ok(0)
    })
}

pub fn listen(fd: u32, backlog: u32) -> isize {
    call(fd, |socket| {
        net::listen(socket, backlog as i32)?;
        Ok(0)
    })
}

// Validate before any operation that could dequeue data or a connection.
struct Output<'a> {
    bytes: &'a mut [u8],
    size: &'a mut [u8],
}

impl<'a> Output<'a> {
    fn new(bytes: &'a mut [u8], size: &'a mut [u8]) -> io::Result<Self> {
        if bytes.len() != 128 || size != 128u32.to_le_bytes() {
            return Err(Errno::INVAL);
        }
        Ok(Self { bytes, size })
    }

    fn set(self, value: &[u8]) {
        self.bytes[..value.len()].copy_from_slice(value);
        self.size
            .copy_from_slice(&(value.len() as u32).to_le_bytes());
    }

    fn address(self, addr: SocketAddrAny) -> io::Result<()> {
        let mut buf = [0; 28];
        match SocketAddr::try_from(addr)? {
            SocketAddr::V4(a) => {
                buf[..2].copy_from_slice(&2u16.to_le_bytes());
                buf[2..4].copy_from_slice(&a.port().to_be_bytes());
                buf[4..8].copy_from_slice(&a.ip().octets());
                self.set(&buf[..16]);
            }
            SocketAddr::V6(a) => {
                buf[..2].copy_from_slice(&10u16.to_le_bytes());
                buf[2..4].copy_from_slice(&a.port().to_be_bytes());
                buf[4..8].copy_from_slice(&a.flowinfo().to_be_bytes());
                buf[8..24].copy_from_slice(&a.ip().octets());
                buf[24..].copy_from_slice(&a.scope_id().to_le_bytes());
                self.set(&buf);
            }
        }
        Ok(())
    }
}

pub fn getsockname(fd: u32, bytes: &mut [u8], size: &mut [u8]) -> isize {
    call(fd, |socket| {
        Output::new(bytes, size)?.address(net::getsockname(socket)?)?;
        Ok(0)
    })
}

pub fn getsockopt_type(
    fd: u32,
    level: u32,
    option: u32,
    bytes: &mut [u8],
    size: &mut [u8],
) -> isize {
    call(fd, |socket| {
        if (level, option) != (1, 3) {
            return Err(Errno::NOPROTOOPT);
        }
        let out = Output::new(bytes, size)?;
        let ty = match net::sockopt::socket_type(socket)? {
            SocketType::STREAM => 1u32,
            SocketType::DGRAM => 2,
            _ => return Err(Errno::SOCKTNOSUPPORT),
        };
        out.set(&ty.to_le_bytes());
        Ok(0)
    })
}

pub fn accept(fd: u32, bytes: &mut [u8], size: &mut [u8]) -> isize {
    call(fd, |listener| {
        let out = Output::new(bytes, size)?;
        let (socket, peer) = net::acceptfrom(listener)?;
        out.address(peer.ok_or(Errno::IO)?)?;
        register(socket, 0)
    })
}

pub fn accept4_no_address(fd: u32, addr: usize, len: usize, bits: u32) -> isize {
    call(fd, |listener| {
        if addr != 0 || len != 0 {
            return Err(Errno::INVAL);
        }
        register(net::accept_with(listener, flags(bits)?)?, bits)
    })
}

fn recv_flags(bits: u32) -> io::Result<RecvFlags> {
    let mut flags = RecvFlags::empty();
    flags.set(RecvFlags::OOB, bits & 1 != 0);
    flags.set(RecvFlags::PEEK, bits & 2 != 0);
    flags.set(RecvFlags::DONTWAIT, bits & 0x40 != 0);
    flags.set(RecvFlags::WAITALL, bits & 0x100 != 0);
    #[cfg(target_os = "linux")]
    flags.set(RecvFlags::TRUNC, bits & 0x20 != 0);
    if bits & !0x163 != 0 || (cfg!(target_os = "macos") && bits & 0x20 != 0) {
        return Err(Errno::OPNOTSUPP);
    }
    Ok(flags)
}

pub fn recvfrom_no_address(fd: u32, data: &mut [u8], bits: u32, addr: usize) -> isize {
    call(fd, |socket| {
        if addr != 0 {
            return Err(Errno::INVAL);
        }
        let (_, count) = net::recv(socket, data, recv_flags(bits)?)?;
        Ok(count as isize)
    })
}

pub fn recvfrom(fd: u32, data: &mut [u8], bits: u32, bytes: &mut [u8], size: &mut [u8]) -> isize {
    call(fd, |socket| {
        let out = Output::new(bytes, size)?;
        let (_, count, peer) = net::recvfrom(socket, data, recv_flags(bits)?)?;
        if let Some(peer) = peer {
            out.address(peer)?;
        } else {
            out.set(&[]);
        }
        Ok(count as isize)
    })
}

pub fn sendto(fd: u32, data: &[u8], bits: u32, bytes: Option<&[u8]>, len: u32) -> isize {
    call(fd, |socket| {
        if bits & !0x4045 != 0 {
            return Err(Errno::OPNOTSUPP);
        }
        let mut flags = SendFlags::empty();
        flags.set(SendFlags::OOB, bits & 1 != 0);
        flags.set(SendFlags::DONTROUTE, bits & 4 != 0);
        flags.set(SendFlags::DONTWAIT, bits & 0x40 != 0);
        #[cfg(target_os = "linux")]
        flags.set(SendFlags::NOSIGNAL, bits & 0x4000 != 0);
        let count = match (bytes, len) {
            (None, 0) => net::send(socket, data, flags)?,
            _ => net::sendto(socket, data, flags, &address(bytes, len)?)?,
        };
        Ok(count as isize)
    })
}

pub fn write(fd: u32, bytes: &[u8]) -> isize {
    call(fd, |socket| Ok(io::write(socket, bytes)? as isize))
}

#[path = "options.rs"]
mod options;
pub use options::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_revokes_the_number_but_preserves_an_in_flight_socket() {
        let fd = u32::try_from(socket(2, 2 | CLOEXEC, 0)).unwrap();
        let held = lookup(fd).unwrap();
        assert!(
            io::fcntl_getfd(&held)
                .unwrap()
                .contains(io::FdFlags::CLOEXEC)
        );
        assert_eq!(std::thread::spawn(move || close(fd)).join().unwrap(), 0);
        assert_eq!(close(fd), -9);
        assert_eq!(lookup(fd).unwrap_err(), -9);
        assert_eq!(net::sockopt::socket_type(&held).unwrap(), SocketType::DGRAM);
    }

    #[test]
    fn ipv6_flow_and_scope_have_distinct_byte_orders() {
        let expected = SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0x1234, 0x10203, 0x1004);
        let mut bytes = [0; 128];
        let mut size = 128u32.to_le_bytes();
        Output::new(&mut bytes, &mut size)
            .unwrap()
            .address(expected.into())
            .unwrap();
        assert_eq!(size, 28u32.to_le_bytes());
        assert_eq!(bytes[..8], [10, 0, 0x12, 0x34, 0, 1, 2, 3]);
        assert_eq!(bytes[24..28], [4, 16, 0, 0]);
        assert_eq!(
            address(Some(&bytes[..28]), 28).unwrap(),
            SocketAddr::V6(expected)
        );
    }
}
