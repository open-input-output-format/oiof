//! The bytes of the data: copied in the call, or in memory that is shared.

use rustix::fs::{
    fcntl_add_seals, fcntl_get_seals, fstat, ftruncate, memfd_create, MemfdFlags, Mode, OFlags, SealFlags,
};
use rustix::io::Errno;
use rustix::mm::{mmap, munmap, MapFlags, ProtFlags};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub enum Data {
    Copied(bytes::Bytes),
    /// A file or memory whose size does not change; the data is all of it.
    Shared(Arc<OwnedFd>),
}

impl<Source: Into<bytes::Bytes>> From<Source> for Data {
    fn from(source: Source) -> Self {
        Self::Copied(source.into())
    }
}

impl Data {
    /// The bytes, read if they are shared.
    pub fn read(&self) -> io::Result<bytes::Bytes> {
        match self {
            Self::Copied(bytes) => Ok(bytes.clone()),
            Self::Shared(_) => {
                let size = self.size()?;
                let mut bytes = Vec::new();
                bytes.try_reserve_exact(size).map_err(io::Error::other)?;
                bytes.resize(size, 0);
                self.read_at(0, &mut bytes)?;
                Ok(bytes.into())
            }
        }
    }

    /// How many bytes it has.
    pub fn size(&self) -> io::Result<usize> {
        match self {
            Self::Copied(bytes) => Ok(bytes.len()),
            Self::Shared(file) => usize::try_from(fstat(file)?.st_size).map_err(io::Error::other),
        }
    }

    /// Fills `bytes` with those from `offset`.
    pub fn read_at(&self, offset: usize, mut bytes: &mut [u8]) -> io::Result<()> {
        match self {
            Self::Copied(all) => {
                let some = all.get(offset..).and_then(|rest| rest.get(..bytes.len()));
                bytes.copy_from_slice(some.ok_or(io::ErrorKind::UnexpectedEof)?);
            }
            Self::Shared(file) => {
                let mut from = offset as u64;
                while !bytes.is_empty() {
                    match rustix::io::pread(file, &mut *bytes, from) {
                        Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                        Ok(count) => {
                            from += count as u64;
                            bytes = &mut bytes[count..];
                        }
                        Err(Errno::INTR) => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
        }
        Ok(())
    }
}

/// Memory that this program writes and others only read.
#[derive(Debug)]
pub struct Memory {
    start: *mut u8,
    size: usize,
    /// The same memory, open only for reading.
    readable: Arc<OwnedFd>,
}

// SAFETY: the memory is only written through `&mut self`.
unsafe impl Send for Memory {}
// SAFETY: through `&self` nothing of it is reached but its descriptor.
unsafe impl Sync for Memory {}

impl Memory {
    pub fn new(size: usize) -> io::Result<Self> {
        let memory = memfd_create("oiof", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        ftruncate(&memory, size as u64)?;
        fcntl_add_seals(&memory, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
        let path = format!("/proc/self/fd/{}", memory.as_raw_fd());
        let readable = rustix::fs::open(path, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
        // SAFETY: a new mapping, of the size of the memory, which cannot shrink.
        let start = unsafe {
            mmap(std::ptr::null_mut(), size, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, &memory, 0)?
        };
        Ok(Self { start: start.cast(), size, readable: Arc::new(readable) })
    }

    /// To write on it. Not between sending it and its answer: see
    /// [`crate::Output::idle`].
    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the mapping has this size and lives as long as `self`.
        unsafe { std::slice::from_raw_parts_mut(self.start, self.size) }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        // SAFETY: as in `bytes`; nobody writes on it while it is borrowed.
        unsafe { std::slice::from_raw_parts(self.start, self.size) }
    }

    pub(crate) fn size(&self) -> usize {
        self.size
    }

    pub fn data(&self) -> Data {
        Data::Shared(self.readable.clone())
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: it is the mapping made in `new`, which nobody uses any more.
        let _ = unsafe { munmap(self.start.cast(), self.size) };
    }
}

/// What was shared, open to read it in place instead of copying it.
#[derive(Debug)]
pub struct Mapping {
    start: *const u8,
    size: usize,
    /// Which file it is.
    file: (u64, u64),
}

// SAFETY: the mapping is only read, and lives until it is dropped.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
    pub fn size(&self) -> usize {
        self.size
    }

    /// Fills `bytes` with those from `offset`; whether they are there.
    pub fn read_at(&self, offset: usize, bytes: &mut [u8]) -> bool {
        if offset.checked_add(bytes.len()).is_none_or(|end| end > self.size) {
            return false;
        }
        // SAFETY: that part is inside the mapping, which cannot shrink, and
        // `bytes` is memory of this program alone.
        unsafe { std::ptr::copy_nonoverlapping(self.start.add(offset), bytes.as_mut_ptr(), bytes.len()) };
        true
    }

    /// The bytes themselves.
    ///
    /// # Safety
    /// Nobody writes on them while they are borrowed. The sender promises it
    /// until the delivery is dropped; a sender that is not trusted might not
    /// keep it, and then [`Mapping::read_at`] is what to use.
    pub unsafe fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping has this size, and the caller keeps the rest.
        unsafe { std::slice::from_raw_parts(self.start, self.size) }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        // SAFETY: it is the mapping that `Mappings::open` made.
        let _ = unsafe { munmap(self.start.cast_mut().cast(), self.size) };
    }
}

/// The memory that was opened, so that the same one, delivered again and
/// again, is opened once.
#[derive(Debug, Default)]
pub struct Mappings(Vec<Arc<Mapping>>);

/// How many are kept: the one that is current and those before it.
const KEPT: usize = 3;

impl Mappings {
    /// Opens what was shared. Nothing if it has to be read with
    /// [`Data::read_at`]: it was copied, or its size could change, which
    /// would kill the one that reads it in place.
    pub fn open(&mut self, data: &Data) -> io::Result<Option<Arc<Mapping>>> {
        let Data::Shared(file) = data else { return Ok(None) };
        let stat = fstat(file)?;
        let which = (stat.st_dev, stat.st_ino);
        // While it is kept, no other file can have its number.
        if let Some(index) = self.0.iter().position(|mapping| mapping.file == which) {
            let mapping = self.0.remove(index);
            self.0.push(mapping.clone());
            return Ok(Some(mapping));
        }
        let size = usize::try_from(stat.st_size).map_err(io::Error::other)?;
        let is_fixed = fcntl_get_seals(file).is_ok_and(|seals| seals.contains(SealFlags::SHRINK));
        if !is_fixed || size == 0 {
            return Ok(None);
        }
        // SAFETY: a new mapping, only to read, of a file that cannot shrink.
        let start = unsafe { mmap(std::ptr::null_mut(), size, ProtFlags::READ, MapFlags::SHARED, file, 0)? };
        let mapping = Arc::new(Mapping { start: start.cast_const().cast(), size, file: which });
        self.0.push(mapping.clone());
        if self.0.len() > KEPT {
            self.0.remove(0);
        }
        Ok(Some(mapping))
    }
}
