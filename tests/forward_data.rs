use crabsden::{checks, forward, project, to_rattle, to_rust};
use std::fs;

fn round_trip(source: &str, total: bool) {
    let package = to_rattle(source, "values", Some("run"), total, None).unwrap();
    checks::compile(to_rust(package.file("src/lib.rt").unwrap(), "values").unwrap()).unwrap();
}

#[test]
fn retain_propagates_clock_types_only_from_resolved_vector_elements() {
    let source = r#"
        use std::time::{Duration, Instant as Clock};
        fn run() -> usize {
            let mut queue: Vec<Clock> = Vec::new();
            queue.retain(|t| t.elapsed() < Duration::from_secs(3));
            queue.len()
        }
    "#;
    round_trip(source, false);
    assert!(forward::lower(source, Some("run"), true).is_err());
    round_trip(
        "type Ticks = std::vec::Vec<std::time::Duration>; fn run(s: &mut Ticks) { s.retain(|d| d.as_millis() < 5); }",
        false,
    );
    for bad in [
        source.replace("Vec<Clock>", "Vec<u8>"),
        source.replace("fn run()", "fn run<Clock>()"),
        source.replace(
            "queue.retain",
            "let mut queue: Vec<u8> = Vec::new(); queue.retain",
        ),
        source.replace("queue.retain", "queue.retain::<_>"),
        source.replace("t.elapsed()", "{ let t = 0u8; t.elapsed() }"),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}

#[test]
fn map_err_preserves_known_success_values_and_clock_obligations() {
    let wall = r#"
        use std::time::{SystemTime as Stamp, UNIX_EPOCH};
        fn run() -> Result<u128, String> {
            Ok(Stamp::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_millis())
        }"#;
    round_trip(wall, false);
    assert!(forward::lower(wall, Some("run"), true).is_err());
    round_trip(
        r#"
        fn run(p: &std::path::Path) -> Result<bool, String> {
            Ok(std::fs::metadata(p).map_err(|e| e.to_string())?.is_file())
        }"#,
        false,
    );
    for bad in [
        wall.replace("map_err", "map"),
        wall.replace("map_err", "map_err::<String, _>"),
        wall.replace("duration_since(UNIX_EPOCH)", "duration_since()"),
        wall.replace("Stamp::now().duration_since(UNIX_EPOCH)", "opaque()"),
        wall.replace("map_err(|e| e.to_string())", "map_err()"),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}

#[test]
fn selects_a_duration_constructor_among_host_imports() {
    let source = r#"
use std::{fs, time::{Duration as Span, Instant, SystemTime, UNIX_EPOCH}, thread};
struct Interval { length: Span }
fn run(ticks: u64) -> Interval { Interval { length: Span::from_micros(ticks) } }
fn block() { thread::sleep(Span::ZERO); }
fn clock() -> Instant { Instant::now() }
"#;
    let lowered = forward::lower(source, Some("run"), true).unwrap();
    assert!(lowered.needs_std);
    assert!(!lowered.rust.contains("thread"));
    assert!(!lowered.rust.contains("fs"));
    assert!(lowered.rust.contains("Span::from_micros(ticks)"));
    assert!(forward::lower(source, None, false).is_ok());
    assert!(forward::lower(source, Some("block"), true).is_err());
    assert_eq!(
        forward::inspect(source)
            .unwrap()
            .iter()
            .map(|f| f.eligible)
            .collect::<Vec<_>>(),
        [true, true, true]
    );
    round_trip(source, true);
}

#[test]
fn time_values_keep_their_lexical_types_and_core_dependency() {
    let source = r#"
use ::core::time as spans;
use spans::Duration as Period;
type Tick = Period;
fn run(raw: u32, parts: impl IntoIterator<Item = Tick>) -> u128 {
    let width = Tick::new(0, raw);
    let mut result = width.as_nanos();
    for piece in parts { result += piece.as_nanos(); }
    result
}
"#;
    let lowered = forward::lower(source, Some("run"), true).unwrap();
    assert!(!lowered.needs_std);
    assert!(
        lowered
            .obligations
            .iter()
            .any(|o| o.contains("normalizing"))
    );
    round_trip(source, true);
    round_trip(
        r#"
fn run(first: std::time::Instant, last: std::time::Instant) -> u128 {
    use std::time::Duration as Unit;
    let pad = Unit::from_millis(5);
    last.duration_since(first).as_millis() + pad.as_millis()
}
"#,
        false,
    );
    round_trip(
        r#"
use std::time::{SystemTime as Stamp, SystemTimeError, UNIX_EPOCH};
fn run(stamp: Stamp) -> Result<u64, SystemTimeError> {
    Ok(stamp.duration_since(UNIX_EPOCH)?.as_secs())
}
"#,
        true,
    );
    round_trip(
        r#"
fn run(span: core::time::Duration) -> Option<u32> {
    Some(span.checked_mul(4)?.subsec_millis())
}
"#,
        false,
    );
}

#[test]
fn shared_values_and_timestamps_through_reexports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib.rs");
    fs::write(
        &root,
        r#"
mod public { pub use std::{sync::Arc as Shared, time as dates}; }
mod values {
    use crate::public::{Shared as Owner, dates as calendar};
    pub fn run(t: &Owner<calendar::SystemTime>) -> Option<calendar::Duration> {
        let copy = Owner::clone(t);
        calendar::SystemTime::duration_since(&copy, calendar::UNIX_EPOCH).ok()
    }
    pub fn host() { let _ = calendar::SystemTime::now(); }
    pub fn raw(t: Owner<u8>) { let _ = Owner::into_raw(t); }
}
"#,
    )
    .unwrap();
    let pkg = project::convert(&root, "values", Some("values::run"), false, None).unwrap();
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("Arc ownership"))
    );
    assert!(
        pkg.report()
            .obligations
            .iter()
            .any(|o| o.contains("timestamp"))
    );
    checks::compile(to_rust(pkg.file("src/lib.rt").unwrap(), "values").unwrap()).unwrap();
    let host = project::convert(&root, "values", Some("values::host"), false, None).unwrap();
    assert!(
        host.report()
            .obligations
            .iter()
            .any(|o| o.contains("wall clock"))
    );
    assert_eq!(
        project::convert(&root, "values", Some("values::host"), true, None)
            .unwrap_err()
            .code,
        "totality-io"
    );
    let error = project::convert(&root, "values", Some("values::raw"), false, None).unwrap_err();
    assert_eq!(error.code, "unresolved-path");
}

#[test]
fn waker_dispatch_is_partial_even_on_reannotation() {
    for source in [
        "use std::task::Waker as Signal; fn run(batch: impl IntoIterator<Item = Signal>) { for signal in batch { signal.wake(); } }",
        "fn run(signal: &core::task::Waker) { signal.wake_by_ref(); }",
        "type Signal = core::task::Waker; fn run(s: Signal) { <Signal>::wake(s); }",
        "fn run(s: core::task::Waker) { let _ = core::task::Waker::will_wake(&s, &s); }",
    ] {
        let lower = forward::lower(source, Some("run"), false).unwrap();
        assert!(
            lower
                .obligations
                .iter()
                .any(|o| o.contains("waker dispatch"))
        );
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-waker"
        );
        assert_eq!(
            forward::annotate(&lower, None, true).unwrap_err().code,
            "totality-waker"
        );
        round_trip(source, false);
    }
}

#[test]
fn clock_reads_are_partial_even_through_aliases_ufcs_and_chains() {
    for (clock, source) in [
        (
            "monotonic",
            "fn run() { let _ = <std::time::Instant>::now(); }",
        ),
        (
            "wall",
            "fn run() { use std::time::SystemTime as T; type S = T; let _ = S::now(); }",
        ),
        (
            "monotonic",
            "use std::time as t; use t::Instant as I; type A = I; fn run(){ A::now(); }",
        ),
        (
            "monotonic",
            "use std::time::Instant; fn run(x: Instant) { x.elapsed(); }",
        ),
        (
            "monotonic",
            "type Clock = std::time::Instant; fn run() -> u128 { Clock::now().elapsed().as_nanos() }",
        ),
        (
            "monotonic",
            "struct Sample { begin: std::time::Instant } fn run(s:&Sample) -> u64 { s.begin.elapsed().as_secs() }",
        ),
        (
            "monotonic",
            "use std::time::Instant as T; fn run(s: &T) -> u64 { <T>::elapsed(s).as_secs() }",
        ),
        (
            "wall",
            "use std::time as t; fn run() -> Result<u64,t::SystemTimeError> { Ok(t::SystemTime::now().duration_since(t::UNIX_EPOCH)?.as_secs()) }",
        ),
        (
            "wall",
            "use std::time as t; fn run(v:t::SystemTime) -> Result<u64,t::SystemTimeError> { Ok(v.elapsed()?.as_secs()) }",
        ),
        (
            "wall",
            "use std::time::SystemTime as Wall; fn run(v:&Wall) -> u64 { Wall::elapsed(v).unwrap().as_secs() }",
        ),
        (
            "wall",
            "fn run() -> u64 { use std::time::UNIX_EPOCH as Origin; Origin.elapsed().unwrap().as_secs() }",
        ),
        (
            "wall",
            "use std::time::SystemTime as Wall; fn run()->Wall { let read = Wall::now; read() }",
        ),
        (
            "wall",
            "fn run() -> u128 { std::time::SystemTime::UNIX_EPOCH.elapsed().expect(\"past\").as_millis() }",
        ),
    ] {
        let lowered =
            forward::lower(source, Some("run"), false).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert!(lowered.needs_std);
        assert!(
            lowered.obligations.iter().any(|o| o.contains("unconfined")
                && o.contains(&format!("{clock} clock"))
                && o.contains("panic")),
            "{source}"
        );
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
        assert_eq!(
            forward::annotate(&lowered, None, true).unwrap_err().code,
            "totality-io",
            "{source}"
        );
        round_trip(source, false);
    }
}

#[test]
fn local_homonyms_and_fixed_timestamp_arithmetic_are_not_clock_reads() {
    for source in [
        "struct Local; impl Local { fn now()->Self { Self } fn elapsed(&self)->u8 { 2 } } fn run()->u8 { Local::now().elapsed() }",
        "use std::time::Instant; fn run(a:Instant,b:Instant)->u64{ b.duration_since(a).as_secs() }",
        "use std::time::{SystemTime as T,UNIX_EPOCH}; fn run(t:T)->Option<u64>{Some(t.duration_since(UNIX_EPOCH).ok()?.as_secs())}",
    ] {
        let lowered = forward::lower(source, Some("run"), true).unwrap();
        assert!(lowered.obligations.iter().all(|o| !o.contains("clock")));
        round_trip(source, true);
    }
}

#[test]
fn metadata_callback_has_a_scoped_receiver() {
    let source = r#"
        use std::{fs::metadata as stat, time::{SystemTime, Duration}};
        fn run(path:&str, reference:SystemTime)->bool {
            stat(path).and_then(|entry| entry.modified()).ok()
                .and_then(|stamp| reference.duration_since(stamp).ok())
                .is_some_and(|age|age<Duration::from_secs(8))
        }
    "#;
    let lowered = forward::lower(source, Some("run"), false).unwrap();
    assert!(lowered.obligations.iter().any(|o| o.contains("filesystem")));
    assert!(lowered.obligations.iter().all(|o| !o.contains("clock")));
    assert_eq!(
        forward::lower(source, Some("run"), true).unwrap_err().code,
        "totality-io"
    );
    round_trip(source, false);
    for bad in [
        source.replace("entry.modified()", "{ let entry=0; entry.modified() }"),
        source.replace("stat(path)", "Ok(0u8)"),
        source.replace("stat(path)", "std::fs::read(path)"),
        source.replace("stat(path)", "stat(path).ok()"),
        source.replace("|entry|", "|entry: u8|"),
        source.replace("stat(path).and_then", "stat(path).map_err"),
        source
            .replace(
                "stat(path).and_then",
                "{ let stat=|_: &str| Ok(0); stat(path).and_then",
            )
            .replace("modified()).ok()", "modified()) }.ok()"),
    ] {
        assert!(forward::lower(&bad, Some("run"), false).is_err(), "{bad}");
    }
}

#[test]
fn address_values_do_not_enable_sockets_or_methods_on_opaque_receivers() {
    for source in [
        "use std::net::Ipv4Addr as V4; fn run(addr:&V4)->bool { let [a,_,_,_]=addr.octets(); a!=0 && !addr.is_loopback() && !addr.is_private() && !addr.is_link_local() && !addr.is_documentation() }",
        "use std::net::Ipv4Addr; fn run() -> bool { Ipv4Addr::new(192,0,2,1).is_documentation() && Ipv4Addr::LOCALHOST.is_loopback() }",
        "use std::net::Ipv6Addr as V; fn run(v:V)->bool{v.is_unspecified() || V::LOCALHOST.is_loopback()}",
    ] {
        let lowered =
            forward::lower(source, Some("run"), true).unwrap_or_else(|e| panic!("{source} {e:?}"));
        assert!(lowered.obligations.iter().any(|o| o.contains("IP address")));
        assert!(
            lowered
                .obligations
                .iter()
                .all(|o| !o.contains("unconfined"))
        );
        round_trip(source, true);
    }
    for source in [
        "use std::net as net; type Addr = net::Ipv4Addr; fn run(s:&str)->Result<bool,net::AddrParseError>{ Ok(s.parse::<Addr>()?.is_private()) }",
        "use std::net::Ipv6Addr; fn run(s:&str)->Option<bool>{Some(s.parse::<Ipv6Addr>().ok()?.is_unspecified())}",
        "fn run(s:&str)->Option<std::net::Ipv4Addr> { s.parse().ok() }",
    ] {
        let lowered = forward::lower(source, Some("run"), false).unwrap();
        assert!(
            lowered
                .obligations
                .iter()
                .any(|o| o.contains("address parsing is partial"))
        );
        assert_eq!(
            forward::lower(source, Some("run"), true).unwrap_err().code,
            "totality-address"
        );
        assert_eq!(
            forward::annotate(&lowered, None, true).unwrap_err().code,
            "totality-address"
        );
        round_trip(source, false);
    }
    for source in [
        "use std::net as n; fn run() { n::TcpStream::connect(\"fake\"); }",
        "fn run() { let _=std::net::UdpSocket::bind; }",
        "use std::net::Ipv4Addr as V; fn run() { V::new(0); }",
        "use std::net::Ipv4Addr as V; fn run(v:V) { v.is_global(); }",
        "use std::net::Ipv4Addr as V; fn run(v:V) { let v=42; v.is_private(); }",
        "fn run(s:u8) { s.parse::<std::net::Ipv4Addr>().unwrap().is_private(); }",
        "fn run(s:std::net::Ipv6Addr) { s.is_private(); }",
        "fn run(s:std::net::Ipv4Addr) { s.is_private(42); }",
        "use std::net::Ipv4Addr; trait Shadows{fn is_private(self)->bool;} fn run(s:Ipv4Addr)->bool{s.is_private()}",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
    }
}

#[test]
fn data_paths_cannot_grant_unsupported_host_access_or_unrelated_methods() {
    for source in [
        "use ::std::time as core; fn run() { core::Instant::now(); }",
        "type std = ::std::time::Instant; fn run() { std::now(); }",
        "fn run() { type core = ::std::time::Instant; core::now(); }",
        "fn run(_: <std::time::Duration>::Missing) {}",
        "use std::time::Instant; fn run(x: Instant) { x.elapsed(0); }",
        "use std::time::Instant as T; fn run() { T::now(0); }",
        "fn run() { let _ = std::time::SystemTime::now::<u8>(); }",
        "use std::time::Instant as T; fn run() { T::try_now(); }",
        "use std::time::Instant; fn run(x: Instant) { let x = 1; x.elapsed(); }",
        "fn run(x:std::time::SystemTime) { x.elapsed().as_secs(); }",
        "fn run(x:std::time::Instant) { let _=x.elapsed()?.as_secs(); }",
        "fn run(x:std::time::Duration) { x.elapsed(); }",
        "use std::time::Instant; trait Other { fn elapsed(self)->u64; } fn run(x:Instant) { x.elapsed(); }",
        "struct Other; impl Other { fn elapsed(&self) {} } fn run(_:Other, t:Option<std::time::Instant>){ t.unwrap().elapsed(); }",
        "fn run() { let _=std::process::Command::new(\"host\"); }",
        "fn run() { core::time::SystemTime::UNIX_EPOCH; }",
        "fn run() { std::time::Duration::from_secs::other(); }",
        "fn run() { use std::sync as s; s::Mutex::with_level(0); }",
        "use std::sync::Arc as A; use self::A as B; fn run(v: B<u8>) { B::as_ptr(&v); }",
        "fn run(t: std::time::Duration, x: u32) { x.as_secs(); }",
        "fn run(t: std::time::Duration) { let t = 2; t.as_secs(); }",
        "fn run(s: std::task::Waker, x: u32) { x.wake(); }",
        "fn run(s: std::task::Waker) { let s = 2; s.wake(); }",
        "fn run(times: impl IntoIterator<Item = core::time::Duration>) { for x in times { x.wake(); } }",
        "fn run(times: impl IntoIterator<Item = core::task::Waker>) { for x in times { let x = 5; x.wake(); } }",
    ] {
        assert!(
            forward::lower(source, Some("run"), false).is_err(),
            "{source}"
        );
        assert!(!forward::inspect(source).unwrap()[0].eligible, "{source}");
    }
}
