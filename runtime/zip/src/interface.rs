/// Retain the reader by value, including when R is itself an exclusive borrow.
pub trait CrabsdenZip<E>: ::core::marker::Copy {
    type Archive<R: ::std::io::Read + ::std::io::Seek>: CrabsdenZipArchive<E>;
    fn crabsden_zip_open<R: ::std::io::Read + ::std::io::Seek>(
        self,
        reader: R,
    ) -> ::core::result::Result<Self::Archive<R>, E>;
}

pub trait CrabsdenZipArchive<E> {
    type Entry<'a>: CrabsdenZipEntry
    where
        Self: 'a;
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool;
    fn crabsden_zip_raw(&mut self, index: usize) -> ::core::result::Result<Self::Entry<'_>, E>;
    fn crabsden_zip_index(&mut self, index: usize) -> ::core::result::Result<Self::Entry<'_>, E>;
}

pub trait CrabsdenZipEntry: ::std::io::Read {
    fn crabsden_zip_name_raw(&self) -> &[u8];
    fn crabsden_zip_is_dir(&self) -> bool;
    fn crabsden_zip_is_symlink(&self) -> bool;
    fn crabsden_zip_size(&self) -> u64;
    fn crabsden_zip_compressed_size(&self) -> u64;
}
