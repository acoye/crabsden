// The projected program can observe allocation failure, capacity, reset and
// destruction, but never an address. Global slots store T in the allocation.
// Arena slots keep T inline and charge the actual backing store, including
// address-dependent padding. A shared loan of the cursor prevents early reset.
pub const SUPPORT: &str = r#"
use self::__rr_heap::{Allocator, Global, Arena, Box};
mod __rr_heap {
    use ::std::sync::atomic::{AtomicUsize, Ordering};
    use ::std::mem::{align_of, size_of};

    pub enum Slot<T> {
        Heap(Vec<T>),
        Local(Option<T>),
    }
    impl<T> Slot<T> {
        pub fn put(&mut self, value: T) {
            match self {
                Slot::Heap(items) => items.push(value),
                Slot::Local(item) => *item = Some(value),
            }
        }
        pub fn take(&mut self) -> T {
            match self {
                Slot::Heap(items) => items.pop().unwrap(),
                Slot::Local(item) => item.take().unwrap(),
            }
        }
    }

    pub trait Allocator {
        fn get<T>(&self, bytes: usize, alignment: usize) -> Result<Slot<T>, ()>;
        fn grow<T>(&self, old: Slot<T>, before: usize, after: usize, alignment: usize) -> Result<Slot<T>, ()> {
            match self.get(after, alignment) {
                Ok(fresh) => {
                    self.deallocate(old, before, alignment);
                    Ok(fresh)
                }
                Err(()) => {
                    ::std::mem::forget(old);
                    Err(())
                }
            }
        }
        fn deallocate<T>(&self, block: Slot<T>, bytes: usize, alignment: usize) {
            if bytes != size_of::<T>() || alignment != align_of::<T>() {
                ::std::process::abort()
            }
            drop(block)
        }
    }

    #[derive(Clone, Copy)]
    pub struct Global;
    impl Global {
        fn reserve<T>(&self, count: usize) -> Result<Vec<T>, ()> {
            let mut cells = Vec::new();
            cells.try_reserve_exact(count).map_err(|_| ())?;
            Ok(cells)
        }
    }
    impl Allocator for Global {
        fn get<T>(&self, bytes: usize, alignment: usize) -> Result<Slot<T>, ()> {
            if bytes != size_of::<T>() || alignment != align_of::<T>() {
                return Err(());
            }
            self.reserve(1).map(Slot::Heap)
        }
    }

    pub struct Arena {
        cursor: Cursor,
        _owner: Global,
    }
    pub struct Cursor {
        storage: Vec<u8>,
        limit: usize,
        free: AtomicUsize,
    }
    impl Arena {
        pub fn new_in(limit: usize, owner: Global) -> Result<Self, ()> {
            let storage = owner.reserve(limit)?;
            Ok(Self {
                cursor: Cursor { storage, limit, free: AtomicUsize::new(limit) },
                _owner: owner,
            })
        }
        pub fn reset(&mut self) {
            *self.cursor.free.get_mut() = self.cursor.limit;
        }
    }
    impl ::std::ops::Deref for Arena {
        type Target = Cursor;
        fn deref(&self) -> &Cursor { &self.cursor }
    }
    impl Allocator for &Cursor {
        fn get<T>(&self, bytes: usize, alignment: usize) -> Result<Slot<T>, ()> {
            if bytes != size_of::<T>() || alignment != align_of::<T>() {
                return Err(());
            }
            if bytes != 0 {
                let base = self.storage.as_ptr() as usize;
                self.free.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |free| {
                    let end = free.checked_sub(bytes)?;
                    let pad = (base + end) % alignment;
                    end.checked_sub(pad)
                }).map_err(|_| ())?;
            }
            Ok(Slot::Local(None))
        }
    }

    pub struct Box<T, A: Allocator>(Option<Slot<T>>, A);
    impl<T, A: Allocator> Box<T, A> {
        pub fn new_in(value: T, owner: A) -> Self {
            let Ok(mut slot) = owner.get(size_of::<T>(), align_of::<T>()) else {
                ::std::process::abort()
            };
            slot.put(value);
            Self(Some(slot), owner)
        }
    }
    impl<T, A: Allocator> Drop for Box<T, A> {
        fn drop(&mut self) {
            let mut slot = self.0.take().unwrap();
            drop(slot.take());
            self.1.deallocate(slot, size_of::<T>(), align_of::<T>());
        }
    }
}
"#;
