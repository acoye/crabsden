/// The native iterator owns its directory descriptor. Keep entry names
/// borrowed from that iterator's items, including non-UTF-8 data.
pub trait CrabsdenDirectory: CrabsdenFilesystem {
    type Entry;
    type Entries: ::core::iter::Iterator<Item = ::std::io::Result<Self::Entry>>;
    fn crabsden_read_from(self, dir: &::std::fs::File) -> ::std::io::Result<Self::Entries>;
    fn crabsden_file_name(self, entry: &Self::Entry) -> &::std::ffi::CStr;
    fn crabsden_is_directory(self, entry: &Self::Entry) -> bool;
}
