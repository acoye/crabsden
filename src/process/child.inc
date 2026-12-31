pub trait CrabsdenChild: Sized {
    fn id(&self) -> u32;
    fn try_wait(&mut self) -> ::std::io::Result<Option<CrabsdenExit>>;
    fn wait(&mut self) -> ::std::io::Result<CrabsdenExit>;
    fn kill(&mut self) -> ::std::io::Result<()>;
    fn wait_with_output(self) -> ::std::io::Result<CrabsdenOutput>;
}
