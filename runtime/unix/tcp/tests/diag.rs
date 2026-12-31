#![cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../src/diag.rs"]
mod diag;
use diag::{request, response};
use rustix::io::Errno;

const COOKIE: u64 = 0x1234_5678_89ab_cdef;

fn ipv4() -> [u8; 72] {
    request(
        "127.0.0.2:4567".parse().unwrap(),
        "127.0.0.1:8765".parse().unwrap(),
        COOKIE,
    )
    .unwrap()
}

fn finish(packet: &mut [u8]) {
    let len = packet.len() as u32;
    packet[..4].copy_from_slice(&len.to_le_bytes());
}

fn reply(len: u16) -> Vec<u8> {
    let req = ipv4();
    let mut packet = vec![0; 88];
    packet[4] = 20;
    packet[8] = 1;
    packet[16] = 2;
    packet[17] = 1;
    packet[20..68].copy_from_slice(&req[24..]);
    packet[76..80].copy_from_slice(&0x02030405u32.to_le_bytes());
    // An unrelated one-byte attribute with three alignment bytes.
    packet.extend_from_slice(&[5, 0, 8, 0, 3, 0, 0, 0]);
    packet.extend_from_slice(&(len + 4).to_le_bytes());
    packet.extend_from_slice(&[2, 0]);
    packet.extend((1..=len).map(|i| i as u8));
    finish(&mut packet);
    packet
}

#[test]
fn exact_request_binds_both_endpoints_and_cookie_without_dump_flags() {
    let req = ipv4();
    assert_eq!(&req[..8], &[72, 0, 0, 0, 20, 0, 1, 0]);
    assert_eq!(&req[16..24], &[2, 6, 2, 0, 2, 0, 0, 0]);
    assert_eq!(&req[24..26], &4567u16.to_be_bytes());
    assert_eq!(&req[26..28], &8765u16.to_be_bytes());
    assert_eq!(&req[28..32], &[127, 0, 0, 2]);
    assert_eq!(&req[44..48], &[127, 0, 0, 1]);
    assert_eq!(&req[64..], &COOKIE.to_le_bytes());

    let local = "[::1]:8000".parse().unwrap();
    let peer = "[::2]:9000".parse().unwrap();
    let req = request(local, peer, COOKIE).unwrap();
    assert_eq!(req[16], 10);
    assert_eq!(req[43], 1);
    assert_eq!(req[59], 2);
    assert!(request(local, peer, 0).is_err());
    assert!(request(local, peer, u64::MAX).is_err());
    assert!(request(local, "127.0.0.1:80".parse().unwrap(), COOKIE).is_err());
}

#[test]
fn variable_binary_info_and_queue_survive_alignment_and_embedded_nuls() {
    for len in [104, 232, 280, 528] {
        let packet = reply(len);
        let snapshot = response(&ipv4(), &packet).unwrap();
        assert_eq!(snapshot.info.len(), usize::from(len));
        assert_eq!(snapshot.info, &packet[100..]);
        assert_eq!(snapshot.queued, [5, 4, 3, 2]);
    }
}

#[test]
fn missing_malformed_mismatched_and_duplicate_records_fail_closed() {
    let req = ipv4();
    let valid = reply(232);
    for end in 0..valid.len() {
        let mut truncated = valid[..end].to_vec();
        if end >= 4 {
            finish(&mut truncated);
        }
        assert!(response(&req, &truncated).is_err(), "accepted {end} bytes");
    }
    for i in [0, 4, 6, 8, 16, 17, 20, 24, 40, 60, 88, 96, 98, 100] {
        let mut wrong = valid.clone();
        wrong[i] ^= 0x80;
        assert!(response(&req, &wrong).is_err(), "accepted mutation at {i}");
    }
    let mut duplicate = valid.clone();
    duplicate.extend_from_slice(&valid[96..]);
    finish(&mut duplicate);
    assert!(response(&req, &duplicate).is_err());
    assert!(response(&req, &reply(100)).is_err());
}

#[test]
fn kernel_errors_require_a_matching_request_and_negative_errno() {
    let req = ipv4();
    let mut packet = vec![0; 20];
    packet[4] = 2;
    packet[8] = 1;
    packet.extend_from_slice(&req);
    finish(&mut packet);
    for code in [0i32, 1, -4096, i32::MIN] {
        packet[16..20].copy_from_slice(&code.to_le_bytes());
        assert_eq!(response(&req, &packet).unwrap_err(), Errno::PROTO);
    }
    packet[16..20].copy_from_slice(&(-2i32).to_le_bytes());
    assert_eq!(response(&req, &packet).unwrap_err().raw_os_error(), 2);
    packet[28] ^= 1;
    assert_eq!(response(&req, &packet).unwrap_err(), Errno::PROTO);
}
