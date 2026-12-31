#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
use crabsden_unix::*;
use rustix::net::sockopt;
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};

fn pair() -> (TcpStream, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let (server, _) = listener.accept().unwrap();
    (client, server)
}

#[test]
fn rechecks_options_and_preserves_live_stream_ownership() {
    let (mut client, mut server) = pair();
    let mut out = [0x88; 128];
    let mut size = 128u32.to_le_bytes();
    assert_eq!(getsockopt_quickack(&client, 6, 12, &mut out, &mut size), 0);
    assert_eq!(
        &out[..4],
        &u32::from(sockopt::tcp_quickack(&client).unwrap()).to_le_bytes()
    );
    assert_eq!(size, 4u32.to_le_bytes());
    assert_eq!(setsockopt_quickack(&client, 6, 12, Some(&[0; 4]), 4), 0);
    assert!(!sockopt::tcp_quickack(&client).unwrap());
    assert_eq!(
        setsockopt_user_timeout(&client, 6, 18, Some(&1300u32.to_le_bytes()), 4),
        0
    );
    assert_eq!(sockopt::tcp_user_timeout(&client).unwrap(), 1300);
    assert_eq!(
        setsockopt_user_timeout(&client, 6, 18, Some(&[255; 4]), 4),
        -22
    );
    size = 128u32.to_le_bytes();
    assert_eq!(
        getsockopt_user_timeout(&client, 6, 18, &mut out, &mut size),
        0
    );
    assert_eq!(&out[..4], &1300u32.to_le_bytes());
    assert_eq!(&out[4..], &[0x88; 124]);
    assert_eq!(size, 4u32.to_le_bytes());
    assert_eq!(setsockopt_linger(&client, 1, 13, &1u64.to_le_bytes(), 8), 0);
    assert_eq!(
        sockopt::socket_linger(&client).unwrap(),
        Some(Duration::ZERO)
    );
    assert_eq!(setsockopt_linger(&client, 1, 13, &[0; 8], 8), 0);
    assert_eq!(sockopt::socket_linger(&client).unwrap(), None);
    client.write_all(b"a").unwrap();
    let mut byte = [0];
    server.read_exact(&mut byte).unwrap();
    assert_eq!(&byte, b"a");
}

#[test]
fn invalid_options_leave_canaries_and_kernel_state_intact() {
    let (client, _peer) = pair();
    let mut out = [0x88; 128];
    let mut size = 128u32.to_le_bytes();
    assert_eq!(
        getsockopt_user_timeout(&client, 6, 12, &mut out, &mut size),
        -92
    );
    assert_eq!(
        getsockopt_user_timeout(&client, 6, 18, &mut out[1..], &mut size),
        -22
    );
    assert_eq!(
        getsockopt_quickack(&client, 6, 12, &mut out, &mut size[1..]),
        -22
    );
    assert_eq!(out, [0x88; 128]);
    assert_eq!(size, 128u32.to_le_bytes());
    let saved = sockopt::tcp_user_timeout(&client).unwrap();
    assert_eq!(setsockopt_user_timeout(&client, 6, 18, None, 4), -14);
    assert_eq!(
        setsockopt_user_timeout(&client, 6, 18, Some(&[1; 4]), 3),
        -22
    );
    assert_eq!(
        setsockopt_user_timeout(&client, 6, 18, Some(&[1; 3]), 4),
        -22
    );
    assert_eq!(
        setsockopt_user_timeout(&client, 1, 18, Some(&[1; 4]), 4),
        -92
    );
    assert_eq!(sockopt::tcp_user_timeout(&client).unwrap(), saved);
    assert_eq!(setsockopt_linger(&client, 1, 13, &[1; 8], 8), -22);
    assert_eq!(sockopt::socket_linger(&client).unwrap(), None);
}

#[test]
fn retransmission_options_follow_kernel_support() {
    let (client, _peer) = pair();
    macro_rules! check {
        ($get:ident,$set:ident,$key:literal) => {
            let mut out = [0xaa; 128];
            let mut size = 128u32.to_le_bytes();
            let code = $get(&client, 6, $key, &mut out, &mut size);
            println!("option {} returned {code}", $key);
            match code {
                0 => {
                    assert_eq!(size, 4u32.to_le_bytes());
                    assert_eq!(&out[4..], &[0xaa; 124]);
                    assert_eq!($set(&client, 6, $key, Some(&out[..4]), 4), 0);
                }
                -92 => {
                    assert_eq!(size, 128u32.to_le_bytes());
                    assert_eq!(out, [0xaa; 128]);
                    assert_eq!(
                        $set(&client, 6, $key, Some(&100000u32.to_le_bytes()), 4),
                        -92
                    );
                }
                other => panic!("unexpected kernel result: {other}"),
            }
        };
    }
    check!(getsockopt_rto_max_ms, setsockopt_rto_max_ms, 44);
    check!(getsockopt_rto_min_us, setsockopt_rto_min_us, 45);
}

#[test]
fn thread_names_are_nul_terminated_and_scoped() {
    let mut before = [0; 16];
    assert_eq!(prctl_get_name(16, &mut before), 0);
    std::thread::spawn(|| {
        assert_eq!(prctl_set_name(15, b"name"), -22);
        assert_eq!(prctl_set_name(16, b"name\0"), -22);
        assert_eq!(prctl_set_name(15, b"test-thread\0"), 0);
        let mut name = [0xff; 16];
        assert_eq!(prctl_get_name(16, &mut name[1..]), -22);
        assert_eq!(name, [0xff; 16]);
        assert_eq!(prctl_get_name(16, &mut name), 0);
        assert_eq!(&name, b"test-thread\0\0\0\0\0");
    })
    .join()
    .unwrap();
    let mut after = [0; 16];
    assert_eq!(prctl_get_name(16, &mut after), 0);
    assert_eq!(before, after);
}

#[test]
fn diagnostic_lengths_and_live_stream_data_are_preserved() {
    let (mut client, mut server) = pair();
    let mut queue = [0xaa; 4];
    assert_eq!(ioctl_tiocoutq(&client, 0x5411, &mut queue), 0);
    assert_eq!(queue, [0; 4]);
    let message = [0x73; 377];
    client.write_all(&message).unwrap();
    server.read_exact(&mut [0; 377]).unwrap();
    let mut data = [0xcc; 512];
    let mut size = 512u32.to_le_bytes();
    assert_eq!(getsockopt_tcp_info(&server, 6, 11, &mut data, &mut size), 0);
    let len = u32::from_le_bytes(size) as usize;
    assert!((136..=512).contains(&len));
    assert!(data[len..].iter().all(|&b| b == 0xcc));
    assert_eq!(data[0], 1);
    assert_eq!(u64::from_le_bytes(data[128..136].try_into().unwrap()), 377);
    server.write_all(b"reply").unwrap();
    let mut buf = [0; 5];
    client.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"reply");
}

#[test]
fn stalled_peer_has_unacknowledged_bytes() {
    let (mut client, server) = pair();
    sockopt::set_socket_recv_buffer_size(&server, 8192).unwrap();
    sockopt::set_socket_send_buffer_size(&client, 32768).unwrap();
    client.set_nonblocking(true).unwrap();
    let mut blocked = false;
    for _ in 0..1024 {
        match client.write(&[0x5a; 8192]) {
            Ok(0) => panic!("socket stopped accepting bytes"),
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                blocked = true;
                break;
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(blocked);
    let mut count = [0; 4];
    assert_eq!(ioctl_tiocoutq(&client, 0x5411, &mut count), 0);
    assert!(u32::from_le_bytes(count) > 0);
}

#[test]
fn invalid_diagnostic_calls_preserve_all_output_bytes() {
    let (client, _server) = pair();
    let mut data = [0xcc; 512];
    let mut size = 512u32.to_le_bytes();
    assert_eq!(
        getsockopt_tcp_info(&client, 6, 12, &mut data, &mut size),
        -92
    );
    assert_eq!(
        getsockopt_tcp_info(&client, 6, 11, &mut data[1..], &mut size),
        -22
    );
    assert_eq!(
        getsockopt_tcp_info(&client, 6, 11, &mut data, &mut size[..3]),
        -22
    );
    assert_eq!(ioctl_tiocoutq(&client, 0x5412, &mut size), -22);
    assert_eq!(ioctl_tiocoutq(&client, 0x5411, &mut size[1..]), -22);
    assert_eq!(size, 512u32.to_le_bytes());
    size = 128u32.to_le_bytes();
    assert_eq!(
        getsockopt_tcp_info(&client, 6, 11, &mut data, &mut size),
        -22
    );
    assert_eq!(size, 128u32.to_le_bytes());
    assert_eq!(data, [0xcc; 512]);
}
