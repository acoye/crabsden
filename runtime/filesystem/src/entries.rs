pub struct CrabsdenEntries(::rustix::fs::Dir);

impl ::core::iter::Iterator for CrabsdenEntries {
    type Item = ::std::io::Result<::rustix::fs::DirEntry>;

    fn next(&mut self) -> ::core::option::Option<Self::Item> {
        self.0
            .next()
            .map(|item| item.map_err(::std::io::Error::from))
    }
}

impl CrabsdenDirectory for CrabsdenRustix {
    type Entry = ::rustix::fs::DirEntry;
    type Entries = CrabsdenEntries;

    fn crabsden_read_from(self, dir: &::std::fs::File) -> ::std::io::Result<Self::Entries> {
        Ok(CrabsdenEntries(::rustix::fs::Dir::read_from(dir)?))
    }

    fn crabsden_file_name(self, entry: &Self::Entry) -> &::std::ffi::CStr {
        entry.file_name()
    }

    fn crabsden_is_directory(self, entry: &Self::Entry) -> bool {
        entry.file_type() == ::rustix::fs::FileType::Directory
    }
}
