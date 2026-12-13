//! Optional memory map of a disk entry. The only `unsafe` in the crate lives here:
//! mapping a file is unsafe because another process can truncate it while it is mapped.

use std::path::Path;

use memmap2::Mmap;

use super::{Entry, open_checked};
use crate::error::Error;

impl Entry {
    /// Map a disk file. Embedded entries return [`Error::NotOnDisk`].
    ///
    /// The map covers the whole file. [`Entry::with_max_read`] still applies, so a
    /// map cannot read past the configured cap. Symlinks are not followed.
    pub fn map(&self) -> Result<Mmap, Error> {
        let path = self.disk_path().ok_or(Error::NotOnDisk)?;
        map_file(path, self.max_read)
    }
}

fn map_file(path: &Path, max_read: u64) -> Result<Mmap, Error> {
    let (file, len) = open_checked(path, Some(max_read))?;
    if len == 0 {
        return Err(Error::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot map an empty file",
        )));
    }
    // Safety: `file` is a regular file opened without following a final symlink,
    // and `len` was taken from that handle. The map is invalid if the file is
    // truncated by another process; that is the mmap contract.
    unsafe { Mmap::map(&file) }.map_err(Error::from)
}
