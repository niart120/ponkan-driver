//! Linux 版 D3XX 1.1.8 の同期転送。Ex 版はエンドポイントではなく FIFO 番号を取る。
use super::{
    Api, AtomicBool, Device, DeviceInfo, Error, Handle, HandleOps, INPUT, Library, OUTPUT, Result,
    Status, check_stop, finish_write, initial::Drain, status,
};
use std::sync::{Mutex, MutexGuard};

pub(crate) const LIBRARY_NAME: &str = "libftd3xx.so";
pub(super) const WRITE: &str = "FT_WritePipeEx";
pub(super) type Bool = u32;

const FIFO: u8 = 0;
const TIMEOUT_MS: u32 = 200;

pub(super) fn load_library() -> Result<Library> {
    // SAFETY: the application must install FTDI's library in a trusted loader search path.
    unsafe { Library::new(LIBRARY_NAME) }.map_err(Error::Library)
}

// The last FT_Close resets the process-wide FIFO settings. Hold this only across
// Get/Set/Create or Close, never while streaming or joining a worker.
static OPEN_CLOSE: Mutex<()> = Mutex::new(());

fn lock_open_close() -> MutexGuard<'static, ()> {
    OPEN_CLOSE.lock().unwrap_or_else(|e| e.into_inner())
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
        let _guard = lock_open_close();
        check_stop(stop)?;
        self.configure()?;
        // The final stop check and FT_Create run under the same lock. Descriptor
        // verification runs after return and can close a rejected device.
        self.raw.open(candidate, stop)
    }

    // SAFETY: the caller must own this live handle with no outstanding transfers.
    pub(super) unsafe fn close(&self, handle: Handle) {
        let _guard = lock_open_close();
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
            // SAFETY: same initialized struct and FIFO, before FT_Create under the open lock.
            let code = unsafe { (self.set)(&mut config, FIFO.into()) };
            status(code, "FT_SetTransferParams")?;
        }
        Ok(())
    }
}

pub(super) struct Io {
    read: Transfer,
    write: Transfer,
}

impl Io {
    pub(super) fn load(lib: &Library) -> Result<Self> {
        // SAFETY: Linux ftd3xx.h uses DWORD timeouts, not OVERLAPPED pointers.
        // The enclosing Api owns the library for the lifetime of these symbols.
        unsafe {
            Ok(Self {
                read: *lib.get(b"FT_ReadPipeEx\0").map_err(Error::Library)?,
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

    fn read_fifo(&self, buffer: &mut [u8], millis: u32) -> Result<usize> {
        let mut received = 0;
        let length = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        // SAFETY: the worker owns the live handle and both writable outputs exclusively.
        // The synchronous transfer is bounded by length and finishes before either is reused.
        let code = unsafe {
            (self.api.io.read)(
                self.handle,
                FIFO,
                buffer.as_mut_ptr(),
                length,
                &mut received,
                millis,
            )
        };
        status(code, "FT_ReadPipeEx")?;
        if received > length {
            return Err(Error::InvalidResponse);
        }
        Ok(received as usize)
    }

    pub(crate) fn read_transfer(&self, buffer: &mut [u8]) -> Result<usize> {
        self.read_fifo(buffer, TIMEOUT_MS)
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
        let result = self.read_fifo(buffer, millis);
        if let Some(drain) = drain {
            if let Err(error) = drain.check() {
                let _ = self.abort(INPUT);
                return Err(error);
            }
            if matches!(result, Ok(0) | Err(Error::Timeout(_))) {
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
