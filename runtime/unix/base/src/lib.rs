//! Owned descriptors and synchronous signal delivery for Unix targets.
#![forbid(unsafe_code)]

/// Transfer the owned descriptor exactly once. Never retry a failed close,
/// since another thread might already have reused the descriptor number.
pub fn close(file: std::fs::File) -> std::io::Result<usize> {
    nix::unistd::close(file).map(|()| 0).map_err(Into::into)
}

/// Open a C path for reading without acquiring a controlling terminal.
/// Only used when the caller observes success and discards the close result.
pub fn probe(bytes: &[u8]) -> bool {
    use nix::fcntl::{OFlag, open};
    use nix::sys::stat::Mode;

    let Ok(path) = std::ffi::CStr::from_bytes_with_nul(bytes) else {
        return false;
    };
    let Ok(fd) = open(path, OFlag::O_RDONLY | OFlag::O_NOCTTY, Mode::empty()) else {
        return false;
    };
    let _ = nix::unistd::close(fd);
    true
}

/// Process-wide cutoff for subscriptions. Every translated worker launch
/// records the attempt on the parent, before the child can run.
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[doc(hidden)]
pub fn before_spawn() {
    STARTED.store(true, std::sync::atomic::Ordering::Release);
}

/// Synchronous delivery without a handler or a public descriptor.
pub mod signal {
    use nix::errno::Errno;
    use nix::sys::signal::{SigSet, Signal as Host};
    use std::{io, sync::atomic::Ordering};

    #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
    pub enum Signal {
        Hangup,
        Interrupt,
        Quit,
        User1,
        User2,
        Terminate,
        WindowChange,
    }

    // Rattle exposes x86-64 Linux numbers. Resolve by name on the host,
    // where SIGUSR1 and SIGUSR2 in particular can have other values.
    const MAPPING: [(Signal, u32, Host); 7] = [
        (Signal::Hangup, 1, Host::SIGHUP),
        (Signal::Interrupt, 2, Host::SIGINT),
        (Signal::Quit, 3, Host::SIGQUIT),
        (Signal::User1, 10, Host::SIGUSR1),
        (Signal::User2, 12, Host::SIGUSR2),
        (Signal::Terminate, 15, Host::SIGTERM),
        (Signal::WindowChange, 28, Host::SIGWINCH),
    ];

    impl Signal {
        pub fn number(self) -> u32 {
            MAPPING[self as usize].1
        }

        pub fn from_number(number: u32) -> Option<Self> {
            MAPPING.iter().find(|row| row.1 == number).map(|row| row.0)
        }

        fn host(self) -> Host {
            MAPPING[self as usize].2
        }
    }

    pub struct Signals(SigSet);

    impl Signals {
        /// Before the first spawn only the initial thread can subscribe.
        /// Add to its mask permanently, including after dropping this set.
        pub fn new(signals: &[Signal]) -> io::Result<Self> {
            if super::STARTED.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Unsupported.into());
            }
            if signals.is_empty() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            let mut mask = SigSet::empty();
            for signal in signals {
                mask.add(signal.host());
            }
            mask.thread_block()?;
            Ok(Self(mask))
        }

        pub fn wait(&self) -> io::Result<Signal> {
            loop {
                match self.0.wait() {
                    Ok(host) => {
                        return MAPPING
                            .iter()
                            .find(|row| row.2 == host)
                            .map(|row| row.0)
                            .ok_or_else(|| io::ErrorKind::InvalidData.into());
                    }
                    Err(Errno::EINTR) => continue,
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
}
