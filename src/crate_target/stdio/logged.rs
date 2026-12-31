// Inherent file operations are supplied separately at their call sites.
use ::std::fs::{File, Metadata};
use ::std::io::{Error, ErrorKind, Read, Seek, SeekFrom, Write};
use ::std::os::unix::fs::FileExt;

pub trait Logged {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize>;
    fn write(&mut self, buf: &[u8]) -> Result<usize>;
    fn metadata(&mut self) -> Result<Metadata>;
    fn sync_all(&mut self) -> Result<()>;
    fn sync_data(&mut self) -> Result<()>;
    fn set_len(&mut self, len: usize) -> Result<()>;
    fn seek_to(&mut self, offset: usize) -> Result<usize>;
    fn seek_to_end(&mut self) -> Result<usize>;
    fn position(&mut self) -> Result<usize>;
    fn read_at(&mut self, buf: &mut [u8], offset: usize) -> Result<usize>;
    fn write_at(&mut self, buf: &[u8], offset: usize) -> Result<usize>;
}

fn checked_position(offset: u64) -> Result<usize> {
    usize::try_from(offset).map_err(|_| Error::from(ErrorKind::InvalidData))
}

impl Logged for File {
    fn read(&mut self, buf: &mut [u8]) -> Result<usize> {
        Read::read(self, buf)
    }
    fn write(&mut self, buf: &[u8]) -> Result<usize> {
        Write::write(self, buf)
    }
    fn metadata(&mut self) -> Result<Metadata> {
        File::metadata(self)
    }
    fn sync_all(&mut self) -> Result<()> {
        File::sync_all(self)
    }
    fn sync_data(&mut self) -> Result<()> {
        File::sync_data(self)
    }
    fn set_len(&mut self, len: usize) -> Result<()> {
        File::set_len(self, len as u64)
    }
    fn seek_to(&mut self, offset: usize) -> Result<usize> {
        checked_position(self.seek(SeekFrom::Start(offset as u64))?)
    }
    fn seek_to_end(&mut self) -> Result<usize> {
        checked_position(self.seek(SeekFrom::End(0))?)
    }
    fn position(&mut self) -> Result<usize> {
        checked_position(self.stream_position()?)
    }
    fn read_at(&mut self, buf: &mut [u8], offset: usize) -> Result<usize> {
        FileExt::read_at(self, buf, offset as u64)
    }
    fn write_at(&mut self, buf: &[u8], offset: usize) -> Result<usize> {
        FileExt::write_at(self, buf, offset as u64)
    }
}
