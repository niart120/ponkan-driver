//! Windows のパイプ設定、同期転送と初期化時の非同期読み取り。
mod init_read;
mod recovery;

use super::{
    Api, AtomicBool, Device, DeviceInfo, Error, Handle, INPUT, Library, OUTPUT, Result, Status,
    finish_write, status,
};
use init_read::InitRead;
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library as WinLibrary,
};
use std::ptr;
use windows_sys::Win32::System::IO::OVERLAPPED;

pub(crate) const LIBRARY_NAME: &str = "FTD3XXWU.dll";
pub(crate) const ALLOW_EMPTY_FIRST_READ: bool = true;
pub(super) const DRAIN_BEFORE_FIRMWARE_QUERY: bool = true;
pub(super) const WRITE: &str = "FT_WritePipe";
// FT_SetStreamPipe takes BOOLEAN, unlike the BOOL in FT_GetOverlappedResult.
pub(super) type StreamFlag = u8;
pub(super) type Handles = super::HandleOps;
type PipeIo =
    unsafe extern "system" fn(Handle, u8, *mut u8, u32, *mut u32, *mut OVERLAPPED) -> Status;

// Only clean timeouts from the first SPI sequence can lead to a reset.
#[derive(Debug)]
pub(super) enum InitError {
    DrainTimeout,
    ConfigTimeout,
    Other(Error),
}

pub(super) type InitResult<T> = std::result::Result<T, InitError>;
pub(super) const DRAIN_TIMEOUT: InitError = InitError::DrainTimeout;

impl From<Error> for InitError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}

impl From<InitError> for Error {
    fn from(error: InitError) -> Self {
        match error {
            InitError::DrainTimeout => Self::Timeout("drain"),
            InitError::ConfigTimeout => Self::Timeout("D3XX bulk read"),
            InitError::Other(error) => error,
        }
    }
}

pub(super) fn load_library() -> Result<Library> {
    // SAFETY: restrict the vendor DLL search to the executable directory and System32.
    unsafe {
        WinLibrary::load_with_flags(
            LIBRARY_NAME,
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Into::into)
    .map_err(Error::Library)
}

pub(super) struct Io {
    timeout: unsafe extern "system" fn(Handle, u8, u32) -> Status,
    reset_port: unsafe extern "system" fn(Handle) -> Status,
    init_read: InitRead,
    read_ex: PipeIo,
    write: PipeIo,
}

impl Io {
    pub(super) fn load(dll: &Library) -> Result<Self> {
        // SAFETY: The WinUSB D3XX SDK uses an OVERLAPPED pointer for pipe I/O.
        // Api retains the DLL until after the last operation.
        unsafe {
            Ok(Self {
                timeout: *dll.get(b"FT_SetPipeTimeout\0").map_err(Error::Library)?,
                reset_port: *dll.get(b"FT_ResetDevicePort\0").map_err(Error::Library)?,
                init_read: InitRead::load(dll)?,
                read_ex: *dll.get(b"FT_ReadPipeEx\0").map_err(Error::Library)?,
                write: *dll.get(b"FT_WritePipe\0").map_err(Error::Library)?,
            })
        }
    }
}

impl Api {
    fn open_initialized(
        &self,
        candidate: &DeviceInfo,
        stop: &AtomicBool,
        reset: &mut recovery::PortReset,
    ) -> Result<Device<'_>> {
        let mut device = self.open_checked(candidate, stop)?;
        device.initialize(stop, reset)?;
        Ok(device)
    }
}

impl Device<'_> {
    fn initialize(&mut self, stop: &AtomicBool, reset: &mut recovery::PortReset) -> Result<()> {
        self.set_pipe_timeout(INPUT)?;
        self.set_pipe_timeout(OUTPUT)?;
        if let Err(error) = self.initialize_spi(stop) {
            reset.on_spi_error(&error, stop, || {
                // SAFETY: the worker owns the verified handle. All requests have
                // completed and been released before a reset. Only close follows.
                unsafe { (self.api.io.reset_port)(self.handle) == 0 }
            });
            return Err(error.into());
        }
        self.select_firmware(stop)?;
        self.set_stream()?;
        self.set_pipe_timeout(INPUT)
    }

    fn set_pipe_timeout(&self, pipe: u8) -> Result<()> {
        const TIMEOUT_MS: u32 = 200;
        // SAFETY: handle is live, pipe is a fixed endpoint, timeout is nonzero.
        status(
            unsafe { (self.api.io.timeout)(self.handle, pipe, TIMEOUT_MS) },
            "FT_SetPipeTimeout",
        )
    }

    pub(super) fn write(&self, data: &[u8]) -> Result<()> {
        let mut written = 0;
        let length = u32::try_from(data.len()).map_err(|_| Error::InvalidResponse)?;
        // SAFETY: FT_WritePipe only reads its input. Null OVERLAPPED selects a synchronous
        // transfer; data and written stay valid for the entire call. Commands fit in ULONG.
        let result = unsafe {
            (self.api.io.write)(
                self.handle,
                OUTPUT,
                data.as_ptr().cast_mut(),
                length,
                &mut written,
                ptr::null_mut(),
            )
        };
        finish_write(result, written, data.len(), || self.abort(OUTPUT))
    }

    pub(crate) fn read_transfer(&self, buffer: &mut [u8]) -> Result<usize> {
        let mut received = 0;
        let length = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        // SAFETY: This synchronous call can write at most length bytes into the exclusive
        // buffer. Its output DWORD and buffer both outlive the call.
        let code = unsafe {
            (self.api.io.read_ex)(
                self.handle,
                INPUT,
                buffer.as_mut_ptr(),
                length,
                &mut received,
                ptr::null_mut(),
            )
        };
        status(code, "D3XX bulk read")?;
        if received > length {
            return Err(Error::InvalidResponse);
        }
        Ok(received as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_sdk_layout() {
        assert_eq!(size_of::<StreamFlag>(), 1);
        assert_eq!((size_of::<OVERLAPPED>(), align_of::<OVERLAPPED>()), (32, 8));
        assert_eq!(std::mem::offset_of!(OVERLAPPED, hEvent), 24);
    }

    #[test]
    #[ignore = "requires no FTD3XXWU.dll in the application directory or System32"]
    fn missing_winusb_library() {
        let _serial = crate::tests::RESERVATION_TESTS.lock().unwrap();
        let error = crate::enumerate().expect_err("WinUSB D3XX is missing");
        assert!(matches!(error, Error::Library(_)));
        assert!(error.to_string().starts_with("FTD3XXWU.dll:"));
    }

    #[test]
    #[ignore = "requires WinUSB D3XX and no Ponkan board"]
    fn real_library_without_board() -> Result<()> {
        let _serial = crate::tests::RESERVATION_TESTS.lock().unwrap();
        assert!(crate::discover()?.is_empty());
        assert!(crate::enumerate()?.is_empty());
        assert!(matches!(
            crate::tests::board(c"absent").connect(),
            Err(Error::Disconnected)
        ));
        assert!(crate::enumerate()?.is_empty());
        Ok(())
    }
}
