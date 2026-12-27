//! 初期化中だけ OVERLAPPED を使う。完了の確認まで取得スレッドがすべての領域を保持する。
use super::{Device, Error, Handle, INPUT, Library, PipeIo, Result, Status, status};
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    System::{
        IO::OVERLAPPED,
        Threading::{INFINITE, WaitForSingleObject},
    },
};

const PENDING: Status = 24;
const INCOMPLETE: Status = 25;
// Allow the 200 ms driver timeout to complete before forcing a host-side abort.
const WAIT_MS: u32 = 500;
// Request whole bulk packets at both High Speed (512) and SuperSpeed (1024).
// The protocol still accepts at most 16 bytes per configuration response.
const CONFIG_TRANSFER: usize = 1024;

fn copy_config(packet: &[u8], response: &mut [u8; 16]) -> Result<usize> {
    response
        .get_mut(..packet.len())
        .ok_or(Error::InvalidResponse)?
        .copy_from_slice(packet);
    Ok(packet.len())
}

type EventOp = unsafe extern "system" fn(Handle, *mut OVERLAPPED) -> Status;

pub(super) struct InitRead {
    init: EventOp,
    release: EventOp,
    read: PipeIo,
    result: unsafe extern "system" fn(Handle, *mut OVERLAPPED, *mut u32, i32) -> Status,
}

impl Device<'_> {
    pub(super) fn drain(&self) -> Result<()> {
        self.read_initial(&mut vec![0; 0x100000], true).map(|_| ())
    }

    pub(super) fn read_config(&self, buffer: &mut [u8; 16]) -> Result<usize> {
        let mut packet = [0; CONFIG_TRANSFER];
        let n = self.read_initial(&mut packet, false)?;
        copy_config(&packet[..n], buffer)
    }

    fn read_initial(&self, buffer: &mut [u8], drain: bool) -> Result<usize> {
        // SAFETY: self owns a live handle and borrows the DLL for this entire call.
        // There are no concurrent pipe operations or other outstanding requests.
        unsafe {
            self.api
                .init_read
                .run(self.handle, buffer, drain, self.api.abort)
        }
    }
}

impl InitRead {
    pub(super) fn load(dll: &Library) -> Result<Self> {
        // SAFETY: Windows ftd3xx.h uses WINAPI, DWORD counts and a Windows OVERLAPPED.
        // This table is private to the Api that retains the loaded D3XX module.
        unsafe {
            Ok(Self {
                init: *dll
                    .get(b"FT_InitializeOverlapped\0")
                    .map_err(Error::Library)?,
                release: *dll.get(b"FT_ReleaseOverlapped\0").map_err(Error::Library)?,
                read: *dll.get(b"FT_ReadPipe\0").map_err(Error::Library)?,
                result: *dll
                    .get(b"FT_GetOverlappedResult\0")
                    .map_err(Error::Library)?,
            })
        }
    }

    // SAFETY: the caller keeps the device and module alive and exclusively owns INPUT.
    unsafe fn run(
        &self,
        handle: Handle,
        buffer: &mut [u8],
        drain: bool,
        abort: unsafe extern "system" fn(Handle, u8) -> Status,
    ) -> Result<usize> {
        let len = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        let mut ov = OVERLAPPED::default();
        let mut count = 0;
        let request = &raw mut ov;
        // SAFETY: request points to writable, aligned storage until release.
        let initialized = unsafe { (self.init)(handle, request) };
        status(initialized, "FT_InitializeOverlapped")?;
        let event = ov.hEvent;
        // SAFETY: No moves or accesses to ov or the output storage while pending.
        // The caller's buffer is exclusive for at least len bytes until completion.
        let mut code = unsafe {
            (self.read)(
                handle,
                INPUT,
                buffer.as_mut_ptr(),
                len,
                &raw mut count,
                request.cast(),
            )
        };
        let mut forced = false;
        if matches!(code, PENDING | INCOMPLETE) {
            // SAFETY: D3XX owns this event until FT_ReleaseOverlapped below.
            forced = unsafe { WaitForSingleObject(event, WAIT_MS) } != WAIT_OBJECT_0;
            if forced {
                // SAFETY: the request stays live across cancellation on its own endpoint.
                unsafe { abort(handle, INPUT) };
            }
            // An abort (even FT_OK) does not prove completion. Never unwind, return
            // or release any storage while Windows may still access it.
            loop {
                // SAFETY: the event is still live. Wait for a terminal notification,
                // including when cancellation failed or raced with normal completion.
                if forced && unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                // SAFETY: same handle and stable request as submitted, writable count.
                code = unsafe { (self.result)(handle, request, &raw mut count, 1) };
                if !matches!(code, PENDING | INCOMPLETE) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        // SAFETY: submission failed, completed immediately, or completion was confirmed.
        let release = status(
            unsafe { (self.release)(handle, request) },
            "FT_ReleaseOverlapped",
        );
        if forced {
            return Err(Error::Timeout("FT_ReadPipe"));
        }
        let read = status(code, "D3XX bulk read");
        if let Err(error) = read {
            // SAFETY: the owner still holds the same input pipe.
            let cleanup = status(unsafe { abort(handle, INPUT) }, "FT_AbortPipe");
            if drain && code == 19 {
                cleanup?;
                release?;
                return Ok(0);
            }
            return Err(error);
        }
        release?;
        if count > len {
            return Err(Error::InvalidResponse);
        }
        Ok(count as usize)
    }
}

#[cfg(test)]
mod tests;
