//! Linux UAPI linux/{netlink,sock_diag,inet_diag}.h on x86-64.
//! Each fresh netlink socket makes one exact lookup, never a dump.
//! Keep the wire codec independent of the host for malformed-response tests.
use rustix::io::{Errno, Result};
use std::net::SocketAddr;

const SOCK_DIAG_BY_FAMILY: u16 = 20;
const NLM_F_REQUEST: u16 = 1;
const NLMSG_ERROR: u16 = 2;
const INET_DIAG_INFO: u16 = 2;
const TCP_ESTABLISHED: u8 = 1;
const SEQUENCE: u32 = 1;
const HEADER: usize = 16;
const REQUEST: usize = HEADER + 56;
const MESSAGE: usize = HEADER + 72;

pub(crate) fn request(local: SocketAddr, peer: SocketAddr, cookie: u64) -> Result<[u8; REQUEST]> {
    // INET_DIAG_NOCOOKIE opts out of the kernel's identity check.
    if cookie == u64::MAX || cookie == 0 {
        return Err(Errno::INVAL);
    }
    let mut packet = [0; REQUEST];
    packet[0..4].copy_from_slice(&(REQUEST as u32).to_le_bytes());
    packet[4..6].copy_from_slice(&SOCK_DIAG_BY_FAMILY.to_le_bytes());
    packet[6..8].copy_from_slice(&NLM_F_REQUEST.to_le_bytes());
    packet[8..12].copy_from_slice(&SEQUENCE.to_le_bytes());

    let req = &mut packet[HEADER..];
    req[1] = 6; // IPPROTO_TCP
    req[2] = 1 << (INET_DIAG_INFO - 1);
    req[4..8].copy_from_slice(&(1u32 << TCP_ESTABLISHED).to_le_bytes());
    let id = &mut req[8..];
    id[0..2].copy_from_slice(&local.port().to_be_bytes());
    id[2..4].copy_from_slice(&peer.port().to_be_bytes());
    let family = match (local, peer) {
        (SocketAddr::V4(a), SocketAddr::V4(b)) => {
            id[4..8].copy_from_slice(&a.ip().octets());
            id[20..24].copy_from_slice(&b.ip().octets());
            2 // AF_INET
        }
        (SocketAddr::V6(a), SocketAddr::V6(b)) if a.scope_id() == b.scope_id() => {
            id[4..20].copy_from_slice(&a.ip().octets());
            id[20..36].copy_from_slice(&b.ip().octets());
            id[36..40].copy_from_slice(&a.scope_id().to_le_bytes());
            10 // AF_INET6
        }
        _ => return Err(Errno::AFNOSUPPORT),
    };
    id[40..48].copy_from_slice(&cookie.to_le_bytes());
    req[0] = family;
    Ok(packet)
}

#[derive(Debug)]
pub(crate) struct Snapshot<'a> {
    pub info: &'a [u8],
    pub queued: [u8; 4],
}

pub(crate) fn response<'a>(request: &[u8; REQUEST], bytes: &'a [u8]) -> Result<Snapshot<'a>> {
    let bad = Errno::PROTO;
    let header = bytes.first_chunk::<HEADER>().ok_or(bad)?;
    if header[..4] != (bytes.len() as u32).to_le_bytes() || header[8..12] != SEQUENCE.to_le_bytes()
    {
        return Err(bad);
    }
    let payload = &bytes[HEADER..];
    if header[4..6] == NLMSG_ERROR.to_le_bytes() {
        let code = i32::from_le_bytes(*payload.first_chunk().ok_or(bad)?);
        if !(-4095..0).contains(&code) || payload.get(4..4 + HEADER) != Some(&request[..HEADER]) {
            return Err(bad);
        }
        return Err(Errno::from_raw_os_error(-code));
    }
    if header[4..6] != SOCK_DIAG_BY_FAMILY.to_le_bytes()
        || header[6..8] != [0; 2]
        || bytes.len() < MESSAGE
        || payload[0] != request[HEADER]
        || payload[4..52] != request[HEADER + 8..]
    {
        return Err(bad);
    }
    // tcp_diag_get_info uses the same write_seq - snd_una as SIOCOUTQ
    // for established streams, and tcp_get_info for INET_DIAG_INFO.
    if payload[1] != TCP_ESTABLISHED {
        return Err(Errno::NOTCONN);
    }
    let queued = payload[60..64].try_into().map_err(|_| bad)?;
    let mut attrs = &bytes[MESSAGE..];
    let mut info = None;
    while !attrs.is_empty() {
        let &[lo, hi, kind_lo, kind_hi] = attrs.first_chunk().ok_or(bad)?;
        let len = usize::from(u16::from_le_bytes([lo, hi]));
        let data = attrs.get(4..len).ok_or(bad)?;
        if u16::from_le_bytes([kind_lo, kind_hi]) == INET_DIAG_INFO && info.replace(data).is_some()
        {
            return Err(bad);
        }
        attrs = attrs.get(len.next_multiple_of(4)..).ok_or(bad)?;
    }
    let info = info.ok_or(Errno::NOPROTOOPT)?;
    // Linux struct tcp_info's original prefix ends at tcpi_total_retrans.
    if info.len() < 104 || info[0] != TCP_ESTABLISHED {
        return Err(bad);
    }
    Ok(Snapshot { info, queued })
}
