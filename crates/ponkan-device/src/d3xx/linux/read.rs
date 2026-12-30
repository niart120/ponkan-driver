//! Linux の読み取りは常に一件だけ発行し、同じ取得スレッドで完了を回収する。
use super::{Bool, Device, Drain, Error, FIFO, Handle, INPUT, Library, Result, Status, status};

const PENDING: Status = 24;
const INCOMPLETE: Status = 25;
const TIMEOUT: Status = 19;

// Linux Types.h uses two DWORDs, a union of two DWORDs or a pointer, and HANDLE.
#[repr(C)]
#[derive(Default)]
pub(super) struct Overlapped {
    internal: u32,
    internal_high: u32,
    offset_or_pointer: *mut std::ffi::c_void,
    event: Handle,
}

type EventOp = unsafe extern "C" fn(Handle, *mut Overlapped) -> Status;

pub(super) struct Read {
    pub(super) timeout: unsafe extern "C" fn(Handle, u8, u32) -> Status,
    pub(super) init: EventOp,
    pub(super) submit:
        unsafe extern "C" fn(Handle, u8, *mut u8, u32, *mut u32, *mut Overlapped) -> Status,
    pub(super) result: unsafe extern "C" fn(Handle, *mut Overlapped, *mut u32, Bool) -> Status,
    pub(super) release: EventOp,
}

impl Read {
    pub(super) fn load(lib: &Library) -> Result<Self> {
        // SAFETY: Linux ftd3xx.h uses the Linux OVERLAPPED layout and a DWORD-sized BOOL.
        // Api retains the module until the last request is released.
        unsafe {
            Ok(Self {
                timeout: *lib.get(b"FT_SetPipeTimeout\0").map_err(Error::Library)?,
                init: *lib
                    .get(b"FT_InitializeOverlapped\0")
                    .map_err(Error::Library)?,
                submit: *lib.get(b"FT_ReadPipeAsync\0").map_err(Error::Library)?,
                result: *lib
                    .get(b"FT_GetOverlappedResult\0")
                    .map_err(Error::Library)?,
                release: *lib.get(b"FT_ReleaseOverlapped\0").map_err(Error::Library)?,
            })
        }
    }
}

impl Device<'_> {
    pub(super) fn set_read_timeout(&self, millis: u32) -> Result<()> {
        // SAFETY: the worker owns the idle input endpoint on this live handle.
        status(
            unsafe { (self.api.io.read.timeout)(self.handle, INPUT, millis) },
            "FT_SetPipeTimeout",
        )
    }

    pub(super) fn read_fifo(&self, buffer: &mut [u8], drain: Option<&Drain<'_>>) -> Result<usize> {
        let read = &self.api.io.read;
        let len = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        let mut ov = Overlapped::default();
        let request = &raw mut ov;
        let mut count = 0;
        status(
            // SAFETY: request points to stable, writable storage until release.
            unsafe { (read.init)(self.handle, request) },
            "FT_InitializeOverlapped",
        )?;
        if let Some(drain) = drain
            && let Err(error) = drain.check()
        {
            // SAFETY: initialized request, no transfer submitted.
            unsafe { (read.release)(self.handle, request) };
            return Err(error);
        }
        // SAFETY: the worker keeps the handle, buffer, count and request live and
        // exclusive until the SDK completes the operation, even after a stop request.
        let submitted = unsafe {
            (read.submit)(
                self.handle,
                FIFO,
                buffer.as_mut_ptr(),
                len,
                &raw mut count,
                request,
            )
        };
        // As in the SDK's Bottleneck2_continuous.c, collect even immediate success.
        let accepted = matches!(submitted, 0 | PENDING | INCOMPLETE);
        let completed = if accepted {
            loop {
                // SAFETY: same operation and storage, bWait=TRUE. No early return
                // or release while a transfer can still write to the buffer.
                let code = unsafe { (read.result)(self.handle, request, &raw mut count, 1) };
                if !matches!(code, PENDING | INCOMPLETE) {
                    break code;
                }
                std::thread::yield_now();
            }
        } else {
            submitted
        };
        // SAFETY: submission failed or a terminal result was observed.
        let released = unsafe { (read.release)(self.handle, request) };
        let empty = drain.is_some() && accepted && completed == TIMEOUT;
        if !empty {
            status(
                completed,
                if accepted {
                    "FT_GetOverlappedResult"
                } else {
                    "FT_ReadPipeAsync"
                },
            )?;
        }
        status(released, "FT_ReleaseOverlapped")?;
        if count > len {
            return Err(Error::InvalidResponse);
        }
        Ok(if empty { 0 } else { count as usize })
    }
}

#[cfg(test)]
#[test]
fn overlapped_matches_linux_types_h() {
    assert_eq!((size_of::<Overlapped>(), align_of::<Overlapped>()), (24, 8));
    assert_eq!(std::mem::offset_of!(Overlapped, offset_or_pointer), 8);
    assert_eq!(std::mem::offset_of!(Overlapped, event), 16);
}
