use ::std::any::Any;
use ::std::cell::RefCell;
use ::std::collections::BTreeMap;
use ::std::marker::PhantomData;
use ::std::mem::{ManuallyDrop, needs_drop};

// Every generated declaration owns a distinct nonzero-sized static. Only the
// descriptor is shared. Invariance keeps its erased slot's type fixed.
pub struct Key<T: 'static> {
    stage: u64,
    marker: PhantomData<fn(T) -> T>,
}

struct Callback {
    id: usize,
    destroy: fn(usize),
}

#[derive(Default)]
struct Registry {
    // Missing means untouched. None is a tombstone. A live box contains
    // Option<ManuallyDrop<T>>, so host TLS cleanup frees the storage without
    // invoking user code on the main thread or on skipped values.
    slots: BTreeMap<usize, Option<Box<dyn Any>>>,
    pending: BTreeMap<u64, Vec<Callback>>,
    in_worker: bool,
}

::std::thread_local! {
    static REGISTRY: RefCell<Registry> = RefCell::default();
}

impl<T: 'static> Key<T> {
    pub const fn new(stage: u64) -> Self {
        Self {
            stage,
            marker: PhantomData,
        }
    }

    pub const fn stage(&self) -> u64 {
        self.stage
    }

    pub fn replace(&'static self, value: Option<T>) -> Option<T> {
        let id = ::std::ptr::from_ref(self).addr();
        REGISTRY.with_borrow_mut(|registry| {
            let Registry { slots, pending, .. } = registry;
            let slot = slots.entry(id).or_insert_with(|| {
                // Even an empty first write fixes the order. Plain data
                // stays accessible for the lifetime of the thread.
                if needs_drop::<T>() {
                    pending.entry(self.stage()).or_default().push(Callback {
                        id,
                        destroy: Self::destroy,
                    });
                }
                Some(Box::new(None::<ManuallyDrop<T>>))
            });
            let stored = slot
                .as_mut()
                .unwrap_or_else(|| ::std::process::abort())
                .downcast_mut::<Option<ManuallyDrop<T>>>()
                .unwrap();
            ::std::mem::replace(stored, value.map(ManuallyDrop::new)).map(ManuallyDrop::into_inner)
        })
    }

    fn destroy(id: usize) {
        // Publish the tombstone and release the borrow before drop.
        let erased = REGISTRY
            .with_borrow_mut(|registry| registry.slots.get_mut(&id).unwrap().take().unwrap());
        let stored = erased.downcast::<Option<ManuallyDrop<T>>>().unwrap();
        drop((*stored).map(ManuallyDrop::into_inner));
    }
}

impl Registry {
    fn next(&mut self) -> Option<(u64, Callback)> {
        let mut batch = self.pending.last_entry()?;
        let stage = *batch.key();
        let callback = batch.get_mut().pop().unwrap();
        if batch.get().is_empty() {
            batch.remove();
        }
        Some((stage, callback))
    }
}

/// Wrap the spawned closure once, so cleanup precedes publication of its
/// result and also runs on Rust unwinding. Nested calls share the outer drain.
pub fn worker<F: FnOnce() -> R, R>(f: F) -> R {
    struct Finish;
    impl Drop for Finish {
        fn drop(&mut self) {
            let mut ceiling = u64::MAX;
            while let Some((stage, callback)) = REGISTRY.with_borrow_mut(Registry::next) {
                if stage <= ceiling {
                    ceiling = stage;
                    (callback.destroy)(callback.id);
                }
            }
            REGISTRY.with_borrow_mut(|registry| registry.in_worker = false);
        }
    }

    let nested =
        REGISTRY.with_borrow_mut(|registry| ::std::mem::replace(&mut registry.in_worker, true));
    if nested {
        return f();
    }
    let _finish = Finish;
    f()
}
