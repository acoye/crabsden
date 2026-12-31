impl CrabsdenChild for ::std::process::Child {
    fn id(&self) -> u32 {
        ::std::process::Child::id(self)
    }
    fn try_wait(&mut self) -> ::std::io::Result<Option<CrabsdenExit>> {
        Ok(::std::process::Child::try_wait(self)?.map(|s| CrabsdenExit {
            succeeded: s.success(),
            exit_code: s.code(),
        }))
    }
    fn wait(&mut self) -> ::std::io::Result<CrabsdenExit> {
        let s = ::std::process::Child::wait(self)?;
        Ok(CrabsdenExit {
            succeeded: s.success(),
            exit_code: s.code(),
        })
    }
    fn kill(&mut self) -> ::std::io::Result<()> {
        ::std::process::Child::kill(self)
    }
    fn wait_with_output(self) -> ::std::io::Result<CrabsdenOutput> {
        let o = ::std::process::Child::wait_with_output(self)?;
        Ok(CrabsdenOutput {
            status: CrabsdenExit {
                succeeded: o.status.success(),
                exit_code: o.status.code(),
            },
            stdout: o.stdout,
            stderr: o.stderr,
        })
    }
}
