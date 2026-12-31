/// Operations must use native path bytes, flag values and descriptor semantics.
pub trait CrabsdenFilesystem: ::core::marker::Copy {
    type Flags: ::core::marker::Copy
        + ::core::ops::BitOr<Output = Self::Flags>
        + ::core::ops::BitOrAssign;
    type Descriptor: ::core::convert::Into<::std::fs::File>;
    fn crabsden_flag(self, flag: CrabsdenFlag) -> Self::Flags;
    fn crabsden_errno(self, error: CrabsdenErrno) -> i32;
    fn crabsden_open(
        self,
        path: &::std::path::Path,
        flags: Self::Flags,
    ) -> ::std::io::Result<Self::Descriptor>;
    fn crabsden_openat(
        self,
        parent: &::std::fs::File,
        name: &::std::ffi::OsStr,
        flags: Self::Flags,
    ) -> ::std::io::Result<Self::Descriptor>;
}

pub enum CrabsdenFlag {
    ReadOnly,
    NoFollow,
    CloseOnExec,
    Directory,
    NonBlocking,
}

pub enum CrabsdenErrno {
    Loop,
    NoSpace,
    NotFound,
    Exists,
    Access,
    Permission,
    NotDirectory,
    Interrupted,
}
