//! 初期化中だけ OVERLAPPED を使う。完了の確認まで取得スレッドがすべての領域を保持する。
use super::PipeIo;
use crate::d3xx::{
    Device, Duration, Error, Handle, INPUT, Library, Result, Status, initial::Drain, status,
};
use std::{cell::Cell, time::Instant};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        IO::OVERLAPPED,
        Threading::{INFINITE, WaitForSingleObject},
    },
};

const PENDING: Status = 24;
const INCOMPLETE: Status = 25;
// Allow the 200 ms driver timeout to complete before forcing a host-side abort.
const WAIT_MS: u32 = 500;
const STOP_CHECK: Duration = Duration::from_millis(50);

// SAFETY: event belongs to the outstanding request and stays live throughout.
unsafe fn wait(event: Handle, drain: Option<&Drain<'_>>) -> Result<()> {
    let deadline = Instant::now() + Duration::from_millis(WAIT_MS.into());
    loop {
        let mut until = deadline;
        if let Some(drain) = drain {
            drain.check()?;
            until = until.min(drain.deadline).min(Instant::now() + STOP_CHECK);
        }
        let left = until.saturating_duration_since(Instant::now());
        // Round up to the next millisecond. The wait never exceeds WAIT_MS.
        let ms = left.as_nanos().div_ceil(1_000_000) as u32;
        // SAFETY: the caller retains the initialized OVERLAPPED and event.
        match unsafe { WaitForSingleObject(event, ms) } {
            WAIT_OBJECT_0 => return Ok(()),
            WAIT_TIMEOUT if Instant::now() < deadline => continue,
            _ => return Err(Error::Timeout("FT_ReadPipe")),
        }
    }
}

type EventOp = unsafe extern "system" fn(Handle, *mut OVERLAPPED) -> Status;

pub(super) struct InitRead {
    // One Api per connect. Preserve the primary error even when cleanup fails,
    // but never reset a port after such a failure.
    cleanup_ok: Cell<bool>,
    init: EventOp,
    release: EventOp,
    read: PipeIo,
    result: unsafe extern "system" fn(Handle, *mut OVERLAPPED, *mut u32, i32) -> Status,
}

impl Device<'_> {
    pub(in crate::d3xx) fn read_initial(
        &self,
        buffer: &mut [u8],
        drain: Option<&Drain<'_>>,
    ) -> Result<usize> {
        // SAFETY: self owns a live handle and borrows the DLL for this entire call.
        // There are no concurrent pipe operations or other outstanding requests.
        unsafe {
            self.api
                .io
                .init_read
                .run(self.handle, buffer, drain, self.api.abort)
        }
    }
}

impl InitRead {
    pub(super) fn cleanup_ok(&self) -> bool {
        self.cleanup_ok.get()
    }

    fn record_cleanup(&self, code: Status) -> Status {
        if code != 0 {
            self.cleanup_ok.set(false);
        }
        code
    }

    pub(super) fn load(dll: &Library) -> Result<Self> {
        // SAFETY: Windows ftd3xx.h uses WINAPI, DWORD counts and a Windows OVERLAPPED.
        // This table is private to the Api that retains the loaded D3XX module.
        unsafe {
            Ok(Self {
                cleanup_ok: Cell::new(true),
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
        drain: Option<&Drain<'_>>,
        abort: unsafe extern "system" fn(Handle, u8) -> Status,
    ) -> Result<usize> {
        let len = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        let mut ov = OVERLAPPED::default();
        let mut count = 0;
        let request = &raw mut ov;
        // SAFETY: request points to writable, aligned storage until release.
        let initialized = unsafe { (self.init)(handle, request) };
        status(initialized, "FT_InitializeOverlapped")?;
        if let Some(drain) = drain
            && let Err(error) = drain.check()
        {
            // SAFETY: initialized successfully, no request submitted yet.
            self.record_cleanup(unsafe { (self.release)(handle, request) });
            return Err(error);
        }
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
                request,
            )
        };
        let mut forced = None;
        if matches!(code, PENDING | INCOMPLETE) {
            // SAFETY: D3XX owns this event until FT_ReleaseOverlapped below.
            forced = unsafe { wait(event, drain) }.err();
            if forced.is_some() {
                // SAFETY: the request stays live across cancellation on its own endpoint.
                self.record_cleanup(unsafe { abort(handle, INPUT) });
            }
            // An abort (even FT_OK) does not prove completion. Never unwind, return
            // or release any storage while Windows may still access it.
            loop {
                if forced.is_some()
                    // SAFETY: the event stays live even if cancellation failed.
                    && unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0
                {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                // SAFETY: same handle and stable request as submitted, writable count.
                code = unsafe { (self.result)(handle, request, &raw mut count, 1) };
                if !matches!(code, PENDING | INCOMPLETE) {
                    break;
                }
                if forced.is_none()
                    && let Some(drain) = drain
                    && let Err(error) = drain.check()
                {
                    forced = Some(error);
                    // SAFETY: still pending, with all submission storage retained.
                    self.record_cleanup(unsafe { abort(handle, INPUT) });
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        // SAFETY: submission failed, completed immediately, or completion was confirmed.
        let release = status(
            self.record_cleanup(unsafe { (self.release)(handle, request) }),
            "FT_ReleaseOverlapped",
        );
        if let Some(error) = forced {
            return Err(error);
        }
        let read = status(code, "D3XX bulk read");
        let empty = drain.is_some() && (code == 19 || (code == 0 && count == 0));
        if read.is_err() || empty {
            // SAFETY: the owner still holds the same input pipe.
            let cleanup = status(
                self.record_cleanup(unsafe { abort(handle, INPUT) }),
                "FT_AbortPipe",
            );
            if !empty {
                read?;
            }
            cleanup?;
            release?;
            return Ok(0);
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
