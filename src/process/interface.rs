/// Crabsden process host v1. The caller supplies command execution.
pub trait CrabsdenCommand: Sized {
    fn new<S: AsRef<::std::ffi::OsStr>>(program: S) -> Self;
    fn arg<S: AsRef<::std::ffi::OsStr>>(&mut self, arg: S) -> &mut Self;
    fn args<S: AsRef<::std::ffi::OsStr>, I: IntoIterator<Item = S>>(
        &mut self,
        args: I,
    ) -> &mut Self;
    fn env<K: AsRef<::std::ffi::OsStr>, V: AsRef<::std::ffi::OsStr>>(
        &mut self,
        key: K,
        value: V,
    ) -> &mut Self;
    fn env_remove<K: AsRef<::std::ffi::OsStr>>(&mut self, key: K) -> &mut Self;
    fn env_clear(&mut self) -> &mut Self;
    fn current_dir<P: AsRef<::std::path::Path>>(&mut self, dir: P) -> &mut Self;
    fn get_program(&self) -> &::std::ffi::OsStr;
    fn get_current_dir(&self) -> Option<&::std::path::Path>;
    fn get_args(&self) -> ::std::vec::IntoIter<&::std::ffi::OsStr>;
    fn get_envs(&self) -> ::std::vec::IntoIter<(&::std::ffi::OsStr, Option<&::std::ffi::OsStr>)>;
    fn stdout(&mut self, file: ::std::fs::File) -> &mut Self;
    fn stderr(&mut self, file: ::std::fs::File) -> &mut Self;
    fn status(&mut self) -> ::std::io::Result<CrabsdenExit>;
    fn output(&mut self) -> ::std::io::Result<CrabsdenOutput>;
}

pub struct CrabsdenOutput {
    pub status: CrabsdenExit,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub struct CrabsdenExit {
    pub succeeded: bool,
    pub exit_code: Option<i32>,
}

impl CrabsdenExit {
    pub fn success(&self) -> bool {
        self.succeeded
    }
    pub fn code(&self) -> Option<i32> {
        self.exit_code
    }
}
