//! Linux x86-64 ABI for a closed, single-threaded entry point. The descriptor
//! numbers belong to this program alone. Never borrow or close an arbitrary
//! host number, even when replacing a previously opened logical descriptor.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use rustix::{
    event::{self, PollFd, PollFlags},
    fs::{self, CWD, Mode, OFlags},
    io::{self, Errno},
    process::{self, Resource},
    thread::{self, NanosleepRelativeResult, Timespec},
};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    ffi::CStr,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

fn errno(error: Errno) -> isize {
    #[cfg(target_os = "linux")]
    return -(error.raw_os_error() as isize);
    #[cfg(target_os = "macos")]
    match error {
        Errno::AGAIN => -11,
        Errno::DEADLK => -35,
        Errno::NAMETOOLONG => -36,
        Errno::NOSYS => -38,
        Errno::NOTEMPTY => -39,
        Errno::LOOP => -40,
        Errno::OVERFLOW => -75,
        Errno::NOTSUP | Errno::OPNOTSUPP => -95,
        Errno::TIMEDOUT => -110,
        Errno::STALE => -116,
        Errno::DQUOT => -122,
        Errno::CANCELED => -125,
        _ if (1..=34).contains(&error.raw_os_error()) => -(error.raw_os_error() as isize),
        _ => -5,
    }
}

enum Handle {
    Input(std::io::Stdin),
    Output(std::io::Stdout),
    Error(std::io::Stderr),
    Owned(OwnedFd),
}

impl AsFd for Handle {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Input(f) => f.as_fd(),
            Self::Output(f) => f.as_fd(),
            Self::Error(f) => f.as_fd(),
            Self::Owned(f) => f.as_fd(),
        }
    }
}

type Table = BTreeMap<u32, Handle>;
thread_local! {
    static FILES: RefCell<Table> = RefCell::new(BTreeMap::from([
        (0, Handle::Input(std::io::stdin())),
        (1, Handle::Output(std::io::stdout())),
        (2, Handle::Error(std::io::stderr())),
    ]));
}

fn call(op: impl FnOnce(&mut Table) -> io::Result<isize>) -> isize {
    FILES.with_borrow_mut(op).unwrap_or_else(errno)
}

fn lookup(files: &Table, fd: u32) -> io::Result<&Handle> {
    files.get(&fd).ok_or(Errno::BADF)
}

pub fn close(fd: u32) -> isize {
    call(|files| {
        if let Handle::Owned(file) = files.remove(&fd).ok_or(Errno::BADF)? {
            nix::unistd::close(file).map_err(|e| Errno::from_raw_os_error(e as i32))?;
        }
        Ok(0)
    })
}

pub fn dup2(from: u32, to: u32) -> isize {
    call(|files| {
        let handle = lookup(files, from)?;
        if from != to {
            if to > i32::MAX as u32
                || process::getrlimit(Resource::Nofile)
                    .current
                    .is_some_and(|limit| u64::from(to) >= limit)
            {
                return Err(Errno::BADF);
            }
            // Commit the replacement only after acquiring the new owner.
            let new = io::dup(handle)?;
            files.insert(to, Handle::Owned(new));
        }
        Ok(to as isize)
    })
}

pub fn read(fd: u32, buf: &mut [u8]) -> isize {
    call(|files| Ok(io::read(lookup(files, fd)?, buf)? as isize))
}

pub fn write(fd: u32, bytes: &[u8]) -> isize {
    call(|files| Ok(io::write(lookup(files, fd)?, bytes)? as isize))
}

fn path(bytes: &[u8]) -> io::Result<&CStr> {
    CStr::from_bytes_with_nul(bytes).map_err(|_| Errno::INVAL)
}

const WORKING_DIR: u32 = (-100_i32) as u32;

pub fn open(name: &[u8], flags: u32, mode: u32) -> isize {
    openat(WORKING_DIR, name, flags, mode)
}

pub fn openat(dir: u32, name: &[u8], flags: u32, mode: u32) -> isize {
    call(|files| {
        if dir != WORKING_DIR || flags & !0x100 != 0 || mode != 0 {
            return Err(Errno::INVAL);
        }
        let mut options = OFlags::RDONLY;
        options.set(OFlags::NOCTTY, flags != 0);
        let file = fs::openat(CWD, path(name)?, options, Mode::empty())?;
        let fd = (0..=i32::MAX as u32)
            .find(|n| !files.contains_key(n))
            .ok_or(Errno::MFILE)?;
        files.insert(fd, Handle::Owned(file));
        Ok(fd as isize)
    })
}

pub fn renameat2(old_dir: u32, old: &[u8], new_dir: u32, new: &[u8], flags: u32) -> isize {
    call(|_| {
        if (old_dir, new_dir, flags) != (WORKING_DIR, WORKING_DIR, 0) {
            return Err(Errno::INVAL);
        }
        fs::renameat_with(CWD, path(old)?, CWD, path(new)?, fs::RenameFlags::empty())?;
        Ok(0)
    })
}

pub fn readlink(name: &[u8], buf: &mut [u8], size: u32) -> isize {
    call(|_| {
        if buf.is_empty() || size as usize != buf.len() {
            return Err(Errno::INVAL);
        }
        Ok(fs::readlinkat_raw(CWD, path(name)?, buf)? as isize)
    })
}

// Encode the Linux layout field by field, never exposing host padding.
pub fn fstat(fd: u32, status: &mut [u8]) -> isize {
    call(|files| {
        if status.len() != 144 {
            return Err(Errno::INVAL);
        }
        let stat = fs::fstat(lookup(files, fd)?)?;
        status.fill(0);
        macro_rules! field {
            ($offset:literal, $name:ident, $ty:ty) => {{
                let bytes = (stat.$name as $ty).to_le_bytes();
                status[$offset..$offset + bytes.len()].copy_from_slice(&bytes);
            }};
        }
        field!(0, st_dev, u64);
        field!(8, st_ino, u64);
        field!(16, st_nlink, u64);
        field!(24, st_mode, u32);
        field!(28, st_uid, u32);
        field!(32, st_gid, u32);
        field!(40, st_rdev, u64);
        field!(48, st_size, i64);
        field!(56, st_blksize, i64);
        field!(64, st_blocks, i64);
        field!(72, st_atime, i64);
        field!(80, st_atime_nsec, i64);
        field!(88, st_mtime, i64);
        field!(96, st_mtime_nsec, i64);
        field!(104, st_ctime, i64);
        field!(112, st_ctime_nsec, i64);
        Ok(0)
    })
}

pub fn poll(entry: &mut [u8], count: u32, timeout: u32) -> isize {
    call(|files| {
        let [a, b, c, d, events, 0, 0, 0] = *entry else {
            return Err(Errno::INVAL);
        };
        if count != 1 || events & !7 != 0 {
            return Err(Errno::INVAL);
        }
        let timeout = (timeout <= i32::MAX as u32).then_some(Timespec {
            tv_sec: (timeout / 1000).into(),
            tv_nsec: (timeout % 1000 * 1_000_000).into(),
        });
        let fd = i32::from_le_bytes([a, b, c, d]);
        if fd < 0 {
            return Ok(event::poll(&mut [], timeout.as_ref())? as isize);
        }
        let Some(file) = files.get(&(fd as u32)) else {
            entry[6] = 32; // POLLNVAL, counted as one ready entry.
            return Ok(1);
        };
        let mut descriptors = [PollFd::new(
            file,
            PollFlags::from_bits_retain(events.into()),
        )];
        let n = event::poll(&mut descriptors, timeout.as_ref())?;
        entry[6..].copy_from_slice(&descriptors[0].revents().bits().to_le_bytes());
        Ok(n as isize)
    })
}

fn interval(request: Option<&[u8]>) -> io::Result<Timespec> {
    let bytes = request.ok_or(Errno::FAULT)?;
    let Some((secs, nanos)) = bytes.split_at_checked(8) else {
        return Err(Errno::INVAL);
    };
    let tv_sec = i64::from_le_bytes(secs.try_into().map_err(|_| Errno::INVAL)?);
    let tv_nsec = i64::from_le_bytes(nanos.try_into().map_err(|_| Errno::INVAL)?);
    if tv_sec < 0 || !(0..1_000_000_000).contains(&tv_nsec) {
        return Err(Errno::INVAL);
    }
    Ok(Timespec { tv_sec, tv_nsec })
}

pub fn nanosleep(request: Option<&[u8]>, remaining: Option<&mut [u8]>) -> isize {
    call(|_| {
        if remaining.as_ref().is_some_and(|buf| buf.len() != 16) {
            return Err(Errno::INVAL);
        }
        match thread::nanosleep(&interval(request)?) {
            NanosleepRelativeResult::Ok => Ok(0),
            NanosleepRelativeResult::Err(e) => Err(e),
            NanosleepRelativeResult::Interrupted(left) => {
                if let Some(buf) = remaining {
                    buf[..8].copy_from_slice(&left.tv_sec.to_le_bytes());
                    buf[8..].copy_from_slice(&left.tv_nsec.to_le_bytes());
                }
                Err(Errno::INTR)
            }
        }
    })
}

pub fn clock_nanosleep(
    clock: u32,
    flags: u32,
    request: Option<&[u8]>,
    remaining: Option<&mut [u8]>,
) -> isize {
    call(|_| {
        if clock != 1 || flags != 1 || remaining.is_some() {
            return Err(Errno::INVAL);
        }
        let deadline = interval(request)?;
        #[cfg(target_os = "linux")]
        thread::clock_nanosleep_absolute(thread::ClockId::Monotonic, &deadline)?;
        #[cfg(target_os = "macos")]
        {
            // Darwin lacks clock_nanosleep. Recompute the relative delay
            // against its monotonic clock and propagate interruption.
            let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
            if deadline > now {
                match thread::nanosleep(&(deadline - now)) {
                    NanosleepRelativeResult::Ok => (),
                    NanosleepRelativeResult::Err(e) => return Err(e),
                    NanosleepRelativeResult::Interrupted(_) => return Err(Errno::INTR),
                }
            }
        }
        Ok(0)
    })
}

// Only the impossible null, zero-capacity request is admitted. No process
// lookup or scheduling state is observable through this argument check.
pub fn sched_getattr(_: u32, buf: Option<&mut [u8]>, size: u32, _: u32) -> isize {
    if buf.is_none() && size == 0 {
        errno(Errno::INVAL)
    } else {
        errno(Errno::NOSYS)
    }
}

pub fn getpid() -> isize {
    process::getpid().as_raw_pid() as isize
}

pub fn gettid() -> isize {
    #[cfg(target_os = "linux")]
    return thread::gettid().as_raw_pid() as isize;
    // The projected entry has no workers. The Linux initial thread's
    // identity in this namespace is always the process identity.
    #[cfg(target_os = "macos")]
    getpid()
}

pub fn exit_group(status: u8) -> ! {
    std::process::exit(i32::from(status))
}

mod pipes;
pub use pipes::{fcntl_dupfd, pipe};
