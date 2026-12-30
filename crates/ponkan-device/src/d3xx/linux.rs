//! Linux 版 D3XX 1.1.8。読み書きには FIFO 番号、タイムアウトと中断にはエンドポイントを使う。
mod read;
use super::{
    Api, AtomicBool, Device, DeviceInfo, Error, Handle, HandleOps, INPUT, Library, OUTPUT, Result,
    Status, check_stop, finish_write, initial::Drain, status,
};
use std::sync::{Mutex, MutexGuard, TryLockError};

pub(crate) const LIBRARY_NAME: &str = "libftd3xx.so";
pub(super) const WRITE: &str = "FT_WritePipeEx";
pub(super) type Bool = u32;

const FIFO: u8 = 0;
const TIMEOUT_MS: u32 = 200;

// Rebuilding the SDK's device list can invalidate an open handle. Never wait
// for a live Device here: the caller of enumerate may itself own that Device.
static SESSION: Mutex<()> = Mutex::new(());

pub(super) struct LoadedLibrary {
    library: Library,
    // Field order releases the library before allowing the next enumeration.
    _session: MutexGuard<'static, ()>,
}

impl std::ops::Deref for LoadedLibrary {
    type Target = Library;

    fn deref(&self) -> &Library {
        &self.library
    }
}

pub(super) fn load_library() -> Result<LoadedLibrary> {
    let session = match SESSION.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::WouldBlock) => return Err(Error::Disconnected),
        Err(TryLockError::Poisoned(error)) => error.into_inner(),
    };
    // SAFETY: the application must install FTDI's library in a trusted loader search path.
    let library = unsafe { Library::new(LIBRARY_NAME) }.map_err(Error::Library)?;
    Ok(LoadedLibrary {
        library,
        _session: session,
    })
}

#[repr(C)]
#[derive(Default)]
struct PipeConfig {
    unused: Bool,
    non_thread_safe: Bool,
    urb_count: u8,
    buffer_count: u16,
    buffer_size: u32,
    streaming_size: u32,
}

#[repr(C)]
#[derive(Default)]
struct TransferConfig {
    size: u16,
    pipes: [PipeConfig; 2],
    stop_on_underrun: Bool,
    bit_bang: Bool,
    keep_after_reopen: Bool,
}

type Parameters = unsafe extern "C" fn(*mut TransferConfig, u32) -> Status;
type Transfer = unsafe extern "C" fn(Handle, u8, *mut u8, u32, *mut u32, u32) -> Status;

pub(super) struct Handles {
    raw: HandleOps,
    get: Parameters,
    set: Parameters,
}

impl Handles {
    pub(super) fn load(lib: &Library) -> Result<Self> {
        // SAFETY: both functions take an FT_TRANSFER_CONF pointer and a DWORD FIFO index.
        // Api retains the library until all devices have been closed.
        unsafe {
            Ok(Self {
                raw: HandleOps::load(lib)?,
                get: *lib.get(b"FT_GetTransferParams\0").map_err(Error::Library)?,
                set: *lib.get(b"FT_SetTransferParams\0").map_err(Error::Library)?,
            })
        }
    }

    pub(super) fn open(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Handle> {
        check_stop(stop)?;
        self.configure()?;
        // HandleOps checks stop again before FT_Create.
        self.raw.open(candidate, stop)
    }

    // SAFETY: the caller must own this live handle with no outstanding transfers.
    pub(super) unsafe fn close(&self, handle: Handle) {
        // SAFETY: the caller relinquishes the handle exactly once.
        unsafe { self.raw.close(handle) };
    }

    fn configure(&self) -> Result<()> {
        let mut config = TransferConfig {
            size: size_of::<TransferConfig>() as u16,
            ..Default::default()
        };
        // SAFETY: the sized SDK struct is writable until the synchronous call returns.
        let code = unsafe { (self.get)(&mut config, FIFO.into()) };
        status(code, "FT_GetTransferParams")?;
        if config.stop_on_underrun == 0 {
            config.stop_on_underrun = 1;
            // SAFETY: same initialized struct and FIFO, before FT_Create in this session.
            let code = unsafe { (self.set)(&mut config, FIFO.into()) };
            status(code, "FT_SetTransferParams")?;
        }
        Ok(())
    }
}

pub(super) struct Io {
    read: read::Read,
    write: Transfer,
}

impl Io {
    pub(super) fn load(lib: &Library) -> Result<Self> {
        // SAFETY: Linux FT_WritePipeEx takes a DWORD timeout.
        // The enclosing Api owns the library for the lifetime of these symbols.
        unsafe {
            Ok(Self {
                read: read::Read::load(lib)?,
                write: *lib.get(b"FT_WritePipeEx\0").map_err(Error::Library)?,
            })
        }
    }
}

impl Api {
    pub(crate) fn connect(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Device<'_>> {
        if !self.list()?.iter().any(|item| item.matches(candidate)) {
            return Err(Error::Disconnected);
        }
        let mut device = self.open_checked(candidate, stop)?;
        device.initialize(stop)?;
        device.set_read_timeout(TIMEOUT_MS)?;
        Ok(device)
    }
}

impl Device<'_> {
    pub(super) fn write(&self, data: &[u8]) -> Result<()> {
        let mut written = 0;
        let length = u32::try_from(data.len()).map_err(|_| Error::InvalidResponse)?;
        // SAFETY: the SDK only reads these command bytes, and retains neither pointer.
        let code = unsafe {
            (self.api.io.write)(
                self.handle,
                FIFO,
                data.as_ptr().cast_mut(),
                length,
                &mut written,
                TIMEOUT_MS,
            )
        };
        finish_write(code, written, data.len(), || self.abort(OUTPUT))
    }

    pub(crate) fn read_transfer(&self, buffer: &mut [u8]) -> Result<usize> {
        self.read_fifo(buffer, None)
    }

    pub(super) fn read_initial(
        &self,
        buffer: &mut [u8],
        drain: Option<&Drain<'_>>,
    ) -> Result<usize> {
        let millis = match drain {
            Some(drain) => {
                drain.check()?;
                let remaining = drain
                    .deadline
                    .saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    return Err(Error::Timeout("drain"));
                }
                remaining
                    .as_nanos()
                    .div_ceil(1_000_000)
                    .min(TIMEOUT_MS.into()) as u32
            }
            None => TIMEOUT_MS,
        };
        let result = self
            .set_read_timeout(millis)
            .and_then(|()| self.read_fifo(buffer, drain));
        if let Some(drain) = drain {
            if let Err(error) = drain.check() {
                let _ = self.abort(INPUT);
                return Err(error);
            }
            if matches!(result, Ok(0)) {
                let aborted = self.abort(INPUT);
                drain.check()?;
                aborted?;
                return Ok(0);
            }
        }
        result.inspect_err(|_| {
            let _ = self.abort(INPUT);
        })
    }
}

#[cfg(test)]
mod tests;
