#[derive(Clone, Copy)]
pub struct CrabsdenRustix;

impl CrabsdenFilesystem for CrabsdenRustix {
    type Flags = ::rustix::fs::OFlags;
    type Descriptor = ::rustix::fd::OwnedFd;

    fn crabsden_flag(self, flag: CrabsdenFlag) -> Self::Flags {
        match flag {
            CrabsdenFlag::ReadOnly => Self::Flags::RDONLY,
            CrabsdenFlag::NoFollow => Self::Flags::NOFOLLOW,
            CrabsdenFlag::CloseOnExec => Self::Flags::CLOEXEC,
            CrabsdenFlag::Directory => Self::Flags::DIRECTORY,
            CrabsdenFlag::NonBlocking => Self::Flags::NONBLOCK,
        }
    }

    fn crabsden_errno(self, error: CrabsdenErrno) -> i32 {
        use ::rustix::io::Errno;
        match error {
            CrabsdenErrno::Loop => Errno::LOOP,
            CrabsdenErrno::NoSpace => Errno::NOSPC,
            CrabsdenErrno::NotFound => Errno::NOENT,
            CrabsdenErrno::Exists => Errno::EXIST,
            CrabsdenErrno::Access => Errno::ACCESS,
            CrabsdenErrno::Permission => Errno::PERM,
            CrabsdenErrno::NotDirectory => Errno::NOTDIR,
            CrabsdenErrno::Interrupted => Errno::INTR,
        }
        .raw_os_error()
    }

    fn crabsden_open(
        self,
        path: &::std::path::Path,
        flags: Self::Flags,
    ) -> ::std::io::Result<Self::Descriptor> {
        Ok(::rustix::fs::open(
            path,
            flags,
            ::rustix::fs::Mode::empty(),
        )?)
    }

    fn crabsden_openat(
        self,
        parent: &::std::fs::File,
        name: &::std::ffi::OsStr,
        flags: Self::Flags,
    ) -> ::std::io::Result<Self::Descriptor> {
        Ok(::rustix::fs::openat(
            parent,
            name,
            flags,
            ::rustix::fs::Mode::empty(),
        )?)
    }
}
