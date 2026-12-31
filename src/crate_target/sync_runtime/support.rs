#[doc(hidden)]
pub mod __rr_sync {
    // KEYED_HOOK
    use ::std::fmt;
    use ::std::marker::PhantomData;
    use ::std::ops::{Deref, DerefMut};
    use ::std::sync as host;
    pub use ::std::sync::{RwLockReadGuard, RwLockWriteGuard};

    // Levels distinguish types. The numeric level and acquisition debt belong
    // to the source proof, and are not represented in executable storage.
    pub enum Unleveled {}
    pub enum Leveled {}
    mod sealed {
        pub trait Kind {}
        impl Kind for super::Unleveled {}
        impl Kind for super::Leveled {}
    }
    type Kind<L> = PhantomData<(L, fn(L) -> L)>;

    // Native Rattle locks have no poisoning result. Keep ownership of the
    // actual guard on both paths, including after a Rust panic unwinds.
    fn recover<T>(result: host::LockResult<T>) -> T {
        result.unwrap_or_else(host::PoisonError::into_inner)
    }

    #[derive(Debug, Clone, Copy)]
    pub enum TryLockError {
        WouldBlock,
    }
    impl fmt::Display for TryLockError {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.pad("try_lock failed because the operation would block")
        }
    }
    impl ::std::error::Error for TryLockError {}

    fn attempt<T>(result: host::TryLockResult<T>) -> Result<T, TryLockError> {
        match result {
            Ok(held) => Ok(held),
            Err(host::TryLockError::Poisoned(err)) => Ok(err.into_inner()),
            Err(host::TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
        }
    }

    pub struct Mutex<T, L = Unleveled>(host::Mutex<T>, Kind<L>);

    impl<T> Mutex<T> {
        pub const fn new(value: T) -> Self {
            Self(host::Mutex::new(value), PhantomData)
        }

        pub fn try_lock(&self) -> Result<MutexGuard<'_, T>, TryLockError> {
            attempt(self.0.try_lock()).map(|held| MutexGuard { held })
        }
    }
    impl<T> Mutex<T, Leveled> {
        pub const fn with_level(value: T) -> Self {
            Self(host::Mutex::new(value), PhantomData)
        }
    }
    impl<T, L: sealed::Kind> Mutex<T, L> {
        pub fn lock(&self) -> MutexGuard<'_, T> {
            MutexGuard {
                held: recover(self.0.lock()),
            }
        }
    }
    impl<T, L> Mutex<T, L> {
        pub fn get_mut(&mut self) -> &mut T {
            recover(self.0.get_mut())
        }
        pub fn into_inner(self) -> T {
            recover(self.0.into_inner())
        }
    }
    impl<T> From<T> for Mutex<T> {
        fn from(value: T) -> Self {
            Self::new(value)
        }
    }
    impl<T: Default> Default for Mutex<T> {
        fn default() -> Self {
            Self::new(T::default())
        }
    }
    impl<T, L> fmt::Debug for Mutex<T, L> {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            out.write_str("Mutex { .. }")
        }
    }

    pub struct MutexGuard<'a, T> {
        held: host::MutexGuard<'a, T>,
    }
    impl<T> MutexGuard<'_, T> {
        pub fn unlock(self) {
            ::std::mem::drop(self)
        }
    }
    impl<T> Deref for MutexGuard<'_, T> {
        type Target = T;
        fn deref(&self) -> &T {
            &self.held
        }
    }
    impl<T> DerefMut for MutexGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            &mut self.held
        }
    }

    pub struct RwLock<T, L = Unleveled>(host::RwLock<T>, Kind<L>);

    impl<T> RwLock<T> {
        pub const fn new(value: T) -> Self {
            Self(host::RwLock::new(value), PhantomData)
        }
        pub fn try_read(&self) -> Result<RwLockReadGuard<'_, T>, TryLockError> {
            attempt(self.0.try_read())
        }
        pub fn try_write(&self) -> Result<RwLockWriteGuard<'_, T>, TryLockError> {
            attempt(self.0.try_write())
        }
    }
    impl<T> RwLock<T, Leveled> {
        pub const fn with_level(value: T) -> Self {
            Self(host::RwLock::new(value), PhantomData)
        }
    }
    impl<T, L: sealed::Kind> RwLock<T, L> {
        pub fn read(&self) -> RwLockReadGuard<'_, T> {
            recover(self.0.read())
        }
        pub fn write(&self) -> RwLockWriteGuard<'_, T> {
            recover(self.0.write())
        }
    }
    impl<T, L> RwLock<T, L> {
        pub fn get_mut(&mut self) -> &mut T {
            recover(self.0.get_mut())
        }
        pub fn into_inner(self) -> T {
            recover(self.0.into_inner())
        }
    }
    impl<T> From<T> for RwLock<T> {
        fn from(value: T) -> Self {
            Self::new(value)
        }
    }
    impl<T: Default> Default for RwLock<T> {
        fn default() -> Self {
            Self::new(T::default())
        }
    }
    impl<T: fmt::Debug> fmt::Debug for RwLock<T> {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            let mut fields = out.debug_struct("RwLock");
            match self.try_read() {
                Ok(data) => fields.field("data", &*data),
                Err(_) => fields.field("data", &::std::format_args!("<locked>")),
            };
            fields.finish_non_exhaustive()
        }
    }
}
