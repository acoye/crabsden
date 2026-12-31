// Runtime equivalents of proof tokens. Brand is freely copyable, whereas
// each Half moves independently, takes no space and has no observable state.
#[derive(Clone, Copy)]
pub struct Brand;
pub struct Half(());

impl Half {
    pub fn pair() -> (Self, Self) {
        (Self(()), Self(()))
    }

    pub fn advance(&mut self, _partner: &mut Self) {}
    pub fn update(&mut self, _partner: &mut Self) {}
}

pub trait HasKey {}
pub trait Model {}

pub struct KeyedMutex<T: HasKey>(Mutex<T>);

impl<T: HasKey> KeyedMutex<T> {
    pub fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }

    pub fn with<R, F: FnOnce(&mut T) -> R>(&self, work: F) -> R {
        let mut guard = self.0.lock();
        work(&mut *guard)
    }
}

// Listen before checking the predicate. A notification between the check
// and wait is visible under the same mutex used to enter the host wait.
#[derive(Default)]
pub struct Condvar {
    version: host::Mutex<u32>,
    wake: host::Condvar,
}

pub struct Listener<'a> {
    source: &'a Condvar,
    version: u32,
}

impl Condvar {
    pub const fn new() -> Self {
        Self {
            version: host::Mutex::new(0),
            wake: host::Condvar::new(),
        }
    }

    pub fn listen(&self) -> Listener<'_> {
        Listener {
            source: self,
            version: *recover(self.version.lock()),
        }
    }

    fn announce(&self, notify: fn(&host::Condvar)) {
        let mut version = recover(self.version.lock());
        *version = version.wrapping_add(1);
        // A listener for the new version must not intercept this wake.
        notify(&self.wake);
    }

    pub fn notify_all(&self) {
        self.announce(host::Condvar::notify_all);
    }

    pub fn notify_one(&self) {
        self.announce(host::Condvar::notify_one);
    }
}

impl Listener<'_> {
    pub fn wait(self) {
        let current = recover(self.source.version.lock());
        if *current == self.version {
            drop(recover(self.source.wake.wait(current)));
        }
    }
}
