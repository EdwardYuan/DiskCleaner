//! Physical extent lookup via `FS_IOC_FIEMAP`.
//!
//! This is the only module that uses `unsafe`: it issues one read-only ioctl on a
//! descriptor borrowed from a `std::fs::File`. The request buffer is a `#[repr(C)]`
//! header immediately followed by an inline extent array owned by the caller, so the
//! kernel never sees pointers beyond this call.
#![allow(unsafe_code)]

use std::{fs::File, io, os::fd::AsRawFd};

// asm-generic _IOWR('f', 11, struct fiemap): (3 << 30) | (32 << 16) | ('f' << 8) | 11.
const FS_IOC_FIEMAP: u64 = 0xC020_660B;
const FIEMAP_EXTENT_LAST: u32 = 0x1;
const FIEMAP_EXTENT_UNKNOWN: u32 = 0x2;
const FIEMAP_EXTENT_DELALLOC: u32 = 0x4;
const FIEMAP_EXTENT_DATA_INLINE: u32 = 0x200;
const FIEMAP_EXTENT_SHARED: u32 = 0x1000;
const BATCH: usize = 64;
const MAX_BATCHES: usize = 4096;

#[repr(C)]
struct Header {
    fm_start: u64,
    fm_length: u64,
    fm_flags: u32,
    fm_mapped_extents: u32,
    fm_extent_count: u32,
    fm_reserved: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RawExtent {
    fe_logical: u64,
    fe_physical: u64,
    fe_length: u64,
    fe_reserved64: [u64; 2],
    fe_flags: u32,
    fe_reserved: [u32; 3],
}
#[repr(C)]
struct Request {
    header: Header,
    extents: [RawExtent; BATCH],
}
/// One mapped extent of a file: its physical byte range and whether the filesystem
/// reports the extent as shared with another reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Extent {
    pub physical: u64,
    pub length: u64,
    pub shared: bool,
}

/// Read the mapped extents of a file. Requires only read access; filesystems that do
/// not implement FIEMAP return an error and callers must treat sharing as unknown.
pub fn map(file: &File) -> io::Result<Vec<Extent>> {
    let mut out = vec![];
    let mut start = 0u64;
    for _ in 0..MAX_BATCHES {
        let mut req = Request {
            header: Header {
                fm_start: start,
                fm_length: u64::MAX,
                fm_flags: 0,
                fm_mapped_extents: 0,
                fm_extent_count: BATCH as u32,
                fm_reserved: 0,
            },
            extents: [RawExtent::default(); BATCH],
        };
        // SAFETY: `req` is a live, properly aligned C-layout buffer owned by this
        // stack frame; `file` owns the descriptor for the duration of the call. The
        // kernel reads the header and writes at most BATCH extents into `req.extents`.
        let ret = unsafe {
            libc::ioctl(
                file.as_raw_fd(),
                FS_IOC_FIEMAP as libc::c_ulong,
                &mut req as *mut Request as *mut libc::c_void,
            )
        };
        if ret < 0 {
            return Err(io::Error::last_os_error());
        }
        let mapped = req.header.fm_mapped_extents as usize;
        if mapped > BATCH {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "FIEMAP returned more extents than requested",
            ));
        }
        let mut last = false;
        for e in &req.extents[..mapped] {
            if e.fe_flags & FIEMAP_EXTENT_LAST != 0 {
                last = true;
            }
            // Inline, delalloc and unknown extents have no usable physical range.
            if e.fe_length == 0
                || e.fe_physical == 0
                || e.fe_flags
                    & (FIEMAP_EXTENT_UNKNOWN | FIEMAP_EXTENT_DELALLOC | FIEMAP_EXTENT_DATA_INLINE)
                    != 0
            {
                continue;
            }
            out.push(Extent {
                physical: e.fe_physical,
                length: e.fe_length,
                shared: e.fe_flags & FIEMAP_EXTENT_SHARED != 0,
            })
        }
        if last || mapped < BATCH {
            break;
        }
        let Some(last) = req.extents[..mapped].last() else {
            break;
        };
        start = last.fe_logical.saturating_add(last.fe_length);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    const _: () = assert!(std::mem::size_of::<Header>() == 32);
    const _: () = assert!(std::mem::size_of::<RawExtent>() == 56);
    const _: () = assert!(std::mem::offset_of!(Request, extents) == 32);

    #[test]
    fn map_reports_physical_ranges_when_supported() {
        let path = std::env::temp_dir().join(format!("dc-extents-{}", std::process::id()));
        std::fs::write(&path, vec![7u8; 16384]).unwrap();
        let f = File::open(&path).unwrap();
        let result = map(&f);
        std::fs::remove_file(&path).unwrap();
        match result {
            Ok(extents) => {
                for e in extents {
                    assert!(e.physical > 0 && e.length > 0);
                }
            }
            // Some filesystems and containers do not implement FIEMAP.
            Err(e) => assert!(
                matches!(
                    e.raw_os_error(),
                    Some(
                        libc::EOPNOTSUPP | libc::ENOTTY | libc::ENOSYS | libc::EINVAL | libc::EPERM
                    )
                ),
                "{e}"
            ),
        }
    }
}
