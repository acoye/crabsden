//! Pipes use the same private namespace as open, read, write and close.
//! Handle numbers in the caller's buffers never identify host descriptors.
use super::{Handle, Table, call, lookup};
use rustix::{
    io::{self, Errno},
    process::{self, Resource},
};

fn limit() -> u32 {
    let maximum = i32::MAX as u32 + 1;
    process::getrlimit(Resource::Nofile)
        .current
        .map_or(maximum, |n| n.min(u64::from(maximum)) as u32)
}

fn available(files: &Table, start: u32, limit: u32) -> io::Result<u32> {
    (start..limit)
        .find(|fd| !files.contains_key(fd))
        .ok_or(Errno::MFILE)
}

fn create(files: &mut Table, bytes: &mut [u8], limit: u32) -> io::Result<isize> {
    if bytes.len() != 8 {
        return Err(Errno::INVAL);
    }
    // Reserve both logical slots and acquire both owners before mutating
    // either the caller's bytes or the descriptor table.
    let r = available(files, 0, limit)?;
    let w = available(files, r + 1, limit)?;
    let (reader, writer) = nix::unistd::pipe().map_err(|e| Errno::from_raw_os_error(e as i32))?;
    files.insert(r, Handle::Owned(reader));
    files.insert(w, Handle::Owned(writer));
    bytes[..4].copy_from_slice(&r.to_le_bytes());
    bytes[4..].copy_from_slice(&w.to_le_bytes());
    Ok(0)
}

pub fn pipe(bytes: &mut [u8]) -> isize {
    call(|files| create(files, bytes, limit()))
}

pub fn fcntl_dupfd(fd: u32, command: u32, minimum: u32) -> isize {
    call(|files| {
        let source = lookup(files, fd)?;
        let limit = limit();
        if command != 0 || minimum >= limit {
            return Err(Errno::INVAL);
        }
        // F_DUPFD selects the lowest free slot at or above the minimum,
        // without replacing anything. dup acquires a distinct owned fd
        // sharing the same open file description, with CLOEXEC clear.
        let target = available(files, minimum, limit)?;
        let duplicate = io::dup(source)?;
        files.insert(target, Handle::Owned(duplicate));
        Ok(target as isize)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_descriptors_keep_all_four_bytes_across_holes() {
        let mut table = Table::new();
        for n in 0..=257 {
            if n != 256 {
                table.insert(n, Handle::Output(std::io::stdout()));
            }
        }
        let mut bytes = [0xff; 8];
        assert_eq!(create(&mut table, &mut bytes, 259), Ok(0));
        assert_eq!(bytes, [0, 1, 0, 0, 2, 1, 0, 0]);
        assert!(matches!(table.get(&256), Some(Handle::Owned(_))));
        assert!(matches!(table.get(&257), Some(Handle::Output(_))));
        assert!(matches!(table.get(&258), Some(Handle::Owned(_))));
    }

    #[test]
    fn one_free_slot_never_publishes_half_a_pipe() {
        let mut table = Table::new();
        let mut bytes = [0xcd; 8];
        assert_eq!(create(&mut table, &mut bytes, 1), Err(Errno::MFILE));
        assert!(table.is_empty());
        assert_eq!(bytes, [0xcd; 8]);
    }
}
