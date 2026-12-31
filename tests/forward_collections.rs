use crabsden::{checks, to_rattle, to_rust};

#[test]
fn deque_fields_and_vector_results_keep_their_declared_types() {
    let source = r#"
        use std::collections::VecDeque as Queue;
        struct Reach(Queue<u16>);
        impl Reach {
            fn rotate(&mut self, n:u16) {
                self.0.push_front(n);
                self.0.pop_back();
                self.0.push_back(n);
                self.0.pop_front();
            }
        }
        fn values() -> Vec<u16> { vec![1,2] }
        fn run() -> usize {
            let mut list = values();
            list.splice(1..2, [3,4]);
            let mut reach = Reach(list.into());
            reach.rotate(9);
            reach.0.len()
        }
    "#;
    let pkg = to_rattle(source, "collections", Some("run"), false, None).unwrap();
    checks::compile(to_rust(pkg.file("src/lib.rt").unwrap(), "collections").unwrap()).unwrap();
    let total = to_rattle(source, "collections", Some("run"), true, None).unwrap();
    assert!(
        total
            .report()
            .obligations
            .iter()
            .any(|o| o.contains("splice bounds"))
    );
}

#[test]
fn unknown_shadowed_and_ambiguous_collection_methods_stay_rejected() {
    for case in [
        "fn run(mut n:u8){n.pop_back();}",
        "fn run<T>(mut n:T){n.splice(1..2,[1]);}",
        "fn run(q:&mut std::collections::VecDeque<u8>){q.pop_front(2);}",
        "fn run(q:&mut std::collections::VecDeque<u8>){q.push_back();}",
        "fn run(q:&mut std::collections::VecDeque<u8>){q.pop_front::<u8>();}",
        "fn run(q:&mut std::collections::VecDeque<u8>){let q=1; q.push_back(1);}",
        "trait Add {fn push_front(&self,n:u8);} fn run(q:&mut std::collections::VecDeque<u8>){q.push_front(2);}",
        "struct Vec<T>(T); fn run(v:&mut Vec<u8>){v.splice(0..1, [1]);}",
        "fn list()->Vec<u8>{vec![]} fn run(){let list=|| 4; list().splice(0..1,[1]);}",
        "fn run(v:&mut Vec<u8>){v.splice(0..1);}",
    ] {
        assert!(
            to_rattle(case, "collections", Some("run"), false, None).is_err(),
            "{case}"
        );
    }
}
