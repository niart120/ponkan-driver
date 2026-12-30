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

const WINUSB: &str = "FTD3XXWU.dll";
const WDF: &str = "FTD3XX.dll";
pub(crate) const LIBRARY_NAME: &str = if cfg!(target_arch = "aarch64") {
    WINUSB
} else {
    "FTD3XX.dll / FTD3XXWU.dll"
};
pub(super) const WRITE: &str = "FT_WritePipe";
// FT_SetStreamPipe takes BOOLEAN, unlike the BOOL in FT_GetOverlappedResult.
pub(super) type Bool = u8;
pub(super) type Handles = super::HandleOps;
type PipeIo =
    unsafe extern "system" fn(Handle, u8, *mut u8, u32, *mut u32, *mut OVERLAPPED) -> Status;

fn library_name(beside_exe: impl Fn(&str) -> bool) -> &'static str {
    // A private WinUSB deployment can override a system-wide WDF installation.
    if cfg!(target_arch = "aarch64") || (!beside_exe(WDF) && beside_exe(WINUSB)) {
        WINUSB
    } else {
        WDF
    }
}

pub(super) fn load_library() -> Result<Library> {
    let exe = std::env::current_exe().ok();
    let name = library_name(|dll| {
        exe.as_ref()
            .is_some_and(|path| path.with_file_name(dll).is_file())
    });
    // SAFETY: restrict the vendor DLL search to the executable directory and System32.
    unsafe {
        WinLibrary::load_with_flags(
            name,
            LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    }
    .map(Into::into)
    .map_err(Error::Library)
}

pub(super) struct Io {
    timeout: unsafe extern "system" fn(Handle, u8, u32) -> Status,
    init_read: InitRead,
    read_ex: PipeIo,
    write: PipeIo,
}

impl Io {
    pub(super) fn load(dll: &Library) -> Result<Self> {
        // SAFETY: Both Windows SDKs use an OVERLAPPED pointer for these calls.
        // Api retains the DLL until after the last operation.
        unsafe {
            Ok(Self {
                timeout: *dll.get(b"FT_SetPipeTimeout\0").map_err(Error::Library)?,
                init_read: InitRead::load(dll)?,
                read_ex: *dll.get(b"FT_ReadPipeEx\0").map_err(Error::Library)?,
                write: *dll.get(b"FT_WritePipe\0").map_err(Error::Library)?,
            })
        }
    }
}

impl Api {
    pub(crate) fn connect(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Device<'_>> {
        recovery::connect(
            candidate,
            self.inventory()?,
            stop,
            || self.inventory(),
            || {
                let mut device = self.open_checked(candidate, stop)?;
                device.timeout(INPUT, 200)?;
                device.timeout(OUTPUT, 200)?;
                device.initialize(stop)?;
                device.timeout(INPUT, 200)?;
                Ok(device)
            },
        )
    }
}

impl Device<'_> {
    fn timeout(&self, pipe: u8, millis: u32) -> Result<()> {
        // SAFETY: handle is live, pipe is a fixed endpoint, timeout is nonzero.
        status(
            unsafe { (self.api.io.timeout)(self.handle, pipe, millis) },
            "FT_SetPipeTimeout",
        )
    }

    pub(super) fn write(&self, data: &[u8]) -> Result<()> {
        let mut written = 0;
        // SAFETY: FT_WritePipe only reads its input. Null OVERLAPPED selects a synchronous
        // transfer; data and written stay valid for the entire call. Commands fit in ULONG.
        let result = unsafe {
            (self.api.io.write)(
                self.handle,
                OUTPUT,
                data.as_ptr().cast_mut(),
                data.len() as u32,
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
    fn selects_one_driver_family_before_loading() {
        assert_eq!(library_name(|dll| dll == WINUSB), WINUSB);
        let default = if cfg!(target_arch = "aarch64") {
            WINUSB
        } else {
            WDF
        };
        assert_eq!(library_name(|_| false), default);
        assert_eq!(library_name(|dll| dll == WDF), default);
        assert_eq!(library_name(|_| true), default);
    }

    #[test]
    fn windows_sdk_layout() {
        assert_eq!(size_of::<Bool>(), 1);
        assert_eq!((size_of::<OVERLAPPED>(), align_of::<OVERLAPPED>()), (32, 8));
        assert_eq!(std::mem::offset_of!(OVERLAPPED, hEvent), 24);
    }

    #[test]
    #[ignore = "requires Windows D3XX and no Ponkan board"]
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
