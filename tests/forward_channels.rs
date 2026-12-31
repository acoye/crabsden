use crabsden::{checks, forward, to_rattle, to_rust};

#[test]
fn producers_and_consumers_retain_endpoint_types_and_effects() {
    for source in [
        "use std::sync::mpsc; fn run() -> u8 {let (tx,rx)=mpsc::channel();tx.send(2u8).unwrap();rx.recv().unwrap()}",
        "use std::sync::mpsc::{self as q, TryRecvError}; fn run() -> bool {let pair=q::sync_channel::<u8>(1);let (tx,rx)=pair; tx.clone().try_send(1).unwrap(); matches!(rx.try_recv(), Err(TryRecvError::Disconnected))}",
        "use std::sync::mpsc::Receiver as Inbox; fn run(r:&Inbox<u8>) {let _ = r.recv_timeout(std::time::Duration::ZERO);}",
        "use std::sync::mpsc::Sender; struct Owner { tx:Sender<u8> } fn run(r:Owner) { let _ = r.tx.send(1); }",
        "use std::sync::mpsc::sync_channel as bounded; fn run(){let (a,b)=bounded::<u8>(0);let _=a.try_send(1); let _=b.try_iter().count();}",
    ] {
        let pkg = to_rattle(source, "workers", Some("run"), false, None)
            .unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert!(
            pkg.report()
                .obligations
                .iter()
                .any(|o| o.contains("rendezvous")),
            "{source}"
        );
        let rust = to_rust(pkg.file("src/lib.rt").unwrap(), "workers").unwrap();
        checks::compile(rust).unwrap();
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-sync",
            "{source}"
        );
    }
}

#[test]
fn endpoint_mismatch_unknown_methods_shadowing_and_trait_conflicts_stop() {
    for source in [
        "use std::sync::mpsc; fn run(){let (tx,rx)=mpsc::channel::<u8>();tx.try_send(1);}",
        "use std::sync::mpsc; fn run(){let (tx,rx)=mpsc::channel::<u8>();rx.send(1);}",
        "use std::sync::mpsc; fn run(){let (tx,rx)=mpsc::channel::<u8>();tx.recv();}",
        "use std::sync::mpsc; fn run(){let (tx,rx)=mpsc::channel::<u8>();let tx=0;tx.send(1);}",
        "use std::sync::mpsc; fn run(){let (tx,rx)=mpsc::channel::<u8>();rx.recv(1);}",
        "use std::sync::mpsc::channel; fn run(){let channel=||(1,2);let (a,b)=channel();a.send(1);}",
        "fn run<T>(s:T){ s.recv(); }",
        "fn run<T>(s:std::sync::mpsc::Receiver<T>){s.recv_deadline(1);}",
        "trait Ext {fn recv(&self);} fn run(r:std::sync::mpsc::Receiver<u8>){r.recv();}",
        "fn run(){let _=std::sync::mpsc::TryRecvError::Timeout;}",
        "fn run(){let _=core::sync::mpsc::channel::<u8>();}",
        "fn run(){let _=std::sync::mpsc::channel::<u8>(1);}",
        "fn run(){let _=std::sync::mpsc::sync_channel::<u8>();}",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}
