use self::__rr_byte_pool::Box;

mod __rr_byte_pool {
    use ::std::cell::RefCell;
    use ::std::sync::{Arc, OnceLock};

    type Slab<T> = Arc<[OnceLock<T>]>;

    // Each owner keeps its slab alive even after the creating thread exits.
    // No user callbacks run during a borrow, including during worker cleanup.
    #[derive(Default)]
    struct Pool {
        slots: Slab<u8>,
        next: usize,
    }

    impl Pool {
        fn insert(&mut self, value: u8) -> Box<u8> {
            if self.next == self.slots.len() {
                self.slots = (0..4096).map(|_| OnceLock::new()).collect();
                self.next = 0;
            }
            let slot = self.next;
            self.next += 1;
            self.slots[slot].set(value).unwrap();
            Box {
                slots: self.slots.clone(),
                slot,
            }
        }
    }

    ::std::thread_local!(static CURRENT: RefCell<Pool> = RefCell::default());

    pub(super) struct Box<T> {
        slots: Slab<T>,
        slot: usize,
    }

    impl Box<u8> {
        pub(super) fn new(value: u8) -> Self {
            CURRENT
                .try_with(|pool| pool.borrow_mut().insert(value))
                .unwrap_or_else(|_| Pool::default().insert(value))
        }
    }

    impl<T> ::std::ops::Deref for Box<T> {
        type Target = T;
        fn deref(&self) -> &T {
            self.slots[self.slot].get().unwrap()
        }
    }
}
