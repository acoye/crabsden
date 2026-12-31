//! Linux-only operations on two live logical pipe endpoints. The checked
//! entry has established direction and origin, including for F_DUPFD.
use super::{Handle, Table, call, lookup};
use rustix::{
    fd::OwnedFd,
    io::{self, Errno},
    pipe::{self, SpliceFlags},
};

fn owned(files: &Table, fd: u32) -> io::Result<&OwnedFd> {
    match lookup(files, fd)? {
        Handle::Owned(owner) => Ok(owner),
        _ => Err(Errno::BADF),
    }
}

pub fn tee(from: u32, to: u32, count: usize, flags: u32) -> isize {
    call(|files| {
        if flags != 0 {
            return Err(Errno::INVAL);
        }
        let input = owned(files, from)?;
        let output = owned(files, to)?;
        Ok(pipe::tee(input, output, count, SpliceFlags::empty())? as isize)
    })
}

pub fn splice(
    from: u32,
    offset_in: Option<&mut [u8]>,
    to: u32,
    offset_out: Option<&mut [u8]>,
    count: usize,
    flags: u32,
) -> isize {
    call(|files| {
        if flags != 0 || offset_in.is_some() || offset_out.is_some() {
            return Err(Errno::INVAL);
        }
        let input = owned(files, from)?;
        let output = owned(files, to)?;
        Ok(pipe::splice(input, None, output, None, count, SpliceFlags::empty())? as isize)
    })
}
