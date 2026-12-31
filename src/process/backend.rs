// Rust callers choose std::process::Command explicitly. No process runs
// during translation or when this implementation is compiled.
impl CrabsdenCommand for ::std::process::Command {
    fn new<S: AsRef<::std::ffi::OsStr>>(program: S) -> Self {
        ::std::process::Command::new(program)
    }
    fn arg<S: AsRef<::std::ffi::OsStr>>(&mut self, arg: S) -> &mut Self {
        ::std::process::Command::arg(self, arg)
    }
    fn args<S: AsRef<::std::ffi::OsStr>, I: IntoIterator<Item = S>>(
        &mut self,
        args: I,
    ) -> &mut Self {
        ::std::process::Command::args(self, args)
    }
    fn env<K: AsRef<::std::ffi::OsStr>, V: AsRef<::std::ffi::OsStr>>(
        &mut self,
        key: K,
        value: V,
    ) -> &mut Self {
        ::std::process::Command::env(self, key, value)
    }
    fn env_remove<K: AsRef<::std::ffi::OsStr>>(&mut self, key: K) -> &mut Self {
        ::std::process::Command::env_remove(self, key)
    }
    fn env_clear(&mut self) -> &mut Self {
        ::std::process::Command::env_clear(self)
    }
    fn current_dir<P: AsRef<::std::path::Path>>(&mut self, dir: P) -> &mut Self {
        ::std::process::Command::current_dir(self, dir)
    }
    fn get_program(&self) -> &::std::ffi::OsStr {
        ::std::process::Command::get_program(self)
    }
    fn get_current_dir(&self) -> Option<&::std::path::Path> {
        ::std::process::Command::get_current_dir(self)
    }
    fn get_args(&self) -> ::std::vec::IntoIter<&::std::ffi::OsStr> {
        ::std::process::Command::get_args(self)
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn get_envs(&self) -> ::std::vec::IntoIter<(&::std::ffi::OsStr, Option<&::std::ffi::OsStr>)> {
        ::std::process::Command::get_envs(self)
            .collect::<Vec<_>>()
            .into_iter()
    }
    fn stdout(&mut self, file: ::std::fs::File) -> &mut Self {
        ::std::process::Command::stdout(self, file)
    }
    fn stderr(&mut self, file: ::std::fs::File) -> &mut Self {
        ::std::process::Command::stderr(self, file)
    }
    fn status(&mut self) -> ::std::io::Result<CrabsdenExit> {
        let status = ::std::process::Command::status(self)?;
        Ok(CrabsdenExit {
            succeeded: status.success(),
            exit_code: status.code(),
        })
    }
    fn output(&mut self) -> ::std::io::Result<CrabsdenOutput> {
        let output = ::std::process::Command::output(self)?;
        Ok(CrabsdenOutput {
            status: CrabsdenExit {
                succeeded: output.status.success(),
                exit_code: output.status.code(),
            },
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}
