// Runtime source inserted once at the crate root.
#[allow(dead_code)]
pub mod __rr_slot {
    pub mod slot {
        use ::core::mem::ManuallyDrop;
        use ::std::vec::Vec;

        // A write never destroys a previous occupant. Only clear explicitly
        // runs a destructor. Reads check the erased fullness precondition.
        pub struct Slot<T>(Option<ManuallyDrop<T>>);
        impl<T> Slot<T> {
            pub fn put(&mut self, value: T) {
                self.0 = Some(ManuallyDrop::new(value));
            }
            pub fn get(&self) -> &T {
                self.0.as_deref().expect("empty slot")
            }
            pub fn get_mut(&mut self) -> &mut T {
                self.0.as_deref_mut().expect("empty slot")
            }
            pub fn take(&mut self) -> T {
                ManuallyDrop::into_inner(self.0.take().expect("empty slot"))
            }
            pub fn clear(&mut self) {
                ::core::mem::drop(self.take());
            }
        }

        pub fn empty_array<T, const N: usize>() -> [Slot<T>; N] {
            ::core::array::from_fn(|_| Slot(None))
        }

        pub fn from_array<T, const N: usize>(values: [T; N]) -> [Slot<T>; N] {
            values.map(|v| Slot(Some(ManuallyDrop::new(v))))
        }

        pub struct Slots<T>(Vec<Slot<T>>);
        impl<T> Slots<T> {
            pub const fn new() -> Self {
                Self(Vec::new())
            }
            pub fn with_capacity(capacity: usize) -> Self {
                let mut slots = Vec::with_capacity(capacity);
                slots.resize_with(capacity, || Slot(None));
                Self(slots)
            }
            pub fn capacity(&self) -> usize {
                self.0.len()
            }
            pub fn as_slice(&self) -> &[Slot<T>] {
                &self.0
            }
            pub fn as_mut_slice(&mut self) -> &mut [Slot<T>] {
                &mut self.0
            }
            pub fn at(&self, index: usize) -> &T {
                self.0[index].get()
            }
            pub fn at_mut(&mut self, index: usize) -> &mut T {
                self.0[index].get_mut()
            }
            pub fn put(&mut self, index: usize, value: T) {
                self.0[index].put(value);
            }
            pub fn take(&mut self, index: usize) -> T {
                self.0[index].take()
            }
            pub fn vacated(mut self) -> Self {
                for slot in &mut self.0 {
                    slot.0 = None;
                }
                self
            }
            pub fn into_vec(mut self, len: usize) -> Vec<T> {
                let full = &mut self.0[..len];
                assert!(full.iter().all(|slot| slot.0.is_some()), "empty slot");
                let mut values = Vec::with_capacity(self.capacity());
                values.extend(self.0[..len].iter_mut().map(Slot::take));
                values
            }
        }
    }
    use ::core::mem::{forget, replace};
    use ::std::vec::Vec;
    // A tagged slot cannot be reinterpreted as T. For private arrays
    // requiring a borrowed initialized prefix, keep all occupied indices
    // sorted alongside a dense buffer. Gaps remain uninitialized.
    pub(crate) struct Packed<T, const N: usize> {
        indices: Vec<usize>,
        values: Vec<T>,
    }
    impl<T, const N: usize> Drop for Packed<T, N> {
        fn drop(&mut self) {
            while let Some(value) = self.values.pop() {
                forget(value);
            }
        }
    }
    impl<T, const N: usize> Packed<T, N> {
        pub(crate) fn new() -> Self {
            Self {
                indices: Vec::new(),
                values: Vec::new(),
            }
        }
        pub(crate) fn __rr_slot_entry(&mut self, index: usize) -> Entry<'_, T, N> {
            assert!(index < N, "slot index out of bounds");
            Entry(self, index)
        }
        pub(crate) fn __rr_slot_prefix(&self, end: usize) -> &[T] {
            assert!(
                end == 0 || self.indices.get(end - 1) == Some(&(end - 1)),
                "empty slot"
            );
            &self.values[..end]
        }
    }
    pub(crate) struct Entry<'a, T, const N: usize>(&'a mut Packed<T, N>, usize);
    impl<T, const N: usize> Entry<'_, T, N> {
        pub(crate) fn put(self, value: T) {
            match self.0.indices.binary_search(&self.1) {
                Ok(i) => forget(replace(&mut self.0.values[i], value)),
                Err(i) => {
                    self.0.indices.insert(i, self.1);
                    self.0.values.insert(i, value);
                }
            }
        }
        pub(crate) fn take(self) -> T {
            let i = self.0.indices.binary_search(&self.1).expect("empty slot");
            self.0.indices.remove(i);
            self.0.values.remove(i)
        }
    }
}
