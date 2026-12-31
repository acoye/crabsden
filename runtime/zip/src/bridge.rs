#[derive(Clone, Copy)]
pub struct CrabsdenZip905;

impl CrabsdenZip<::zip::result::ZipError> for CrabsdenZip905 {
    type Archive<R: ::std::io::Read + ::std::io::Seek> = ::zip::ZipArchive<R>;

    fn crabsden_zip_open<R: ::std::io::Read + ::std::io::Seek>(
        self,
        reader: R,
    ) -> ::zip::result::ZipResult<Self::Archive<R>> {
        ::zip::ZipArchive::new(reader)
    }
}

impl<R: ::std::io::Read + ::std::io::Seek> CrabsdenZipArchive<::zip::result::ZipError>
    for ::zip::ZipArchive<R>
{
    type Entry<'a>
        = ::zip::read::ZipFile<'a, R>
    where
        Self: 'a;

    fn len(&self) -> usize {
        ::zip::ZipArchive::len(self)
    }

    fn is_empty(&self) -> bool {
        ::zip::ZipArchive::is_empty(self)
    }

    fn crabsden_zip_raw(&mut self, index: usize) -> ::zip::result::ZipResult<Self::Entry<'_>> {
        self.by_index_raw(index)
    }

    fn crabsden_zip_index(&mut self, index: usize) -> ::zip::result::ZipResult<Self::Entry<'_>> {
        self.by_index(index)
    }
}

impl<R: ::std::io::Read> CrabsdenZipEntry for ::zip::read::ZipFile<'_, R> {
    fn crabsden_zip_name_raw(&self) -> &[u8] {
        ::zip::read::ZipFile::name_raw(self)
    }

    fn crabsden_zip_is_dir(&self) -> bool {
        ::zip::read::ZipFile::is_dir(self)
    }

    fn crabsden_zip_is_symlink(&self) -> bool {
        ::zip::read::ZipFile::is_symlink(self)
    }

    fn crabsden_zip_size(&self) -> u64 {
        ::zip::read::ZipFile::size(self)
    }

    fn crabsden_zip_compressed_size(&self) -> u64 {
        ::zip::read::ZipFile::compressed_size(self)
    }
}
