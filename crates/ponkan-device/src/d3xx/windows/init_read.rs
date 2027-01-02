//! 初期化中だけ OVERLAPPED を使う。完了の確認まで取得スレッドがすべての領域を保持する。
use super::PipeIo;
use crate::d3xx::{
    Device, Duration, Error, Handle, INPUT, Library, Result, Status, check_stop, initial::Drain,
    status,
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

// A late wakeup can miss both deadlines. The earlier deadline determines
// whether this is a recoverable drain timeout (ADR 0012, 0023).
fn wait_interval(
    now: Instant,
    read_deadline: Instant,
    drain: Option<&Drain<'_>>,
) -> Result<Duration> {
    let mut until = read_deadline;
    if let Some(drain) = drain {
        check_stop(drain.stop)?;
        if drain.deadline <= read_deadline && now >= drain.deadline {
            return Err(Error::Timeout("drain"));
        }
        until = until.min(drain.deadline).min(now + STOP_CHECK);
    }
    if now >= read_deadline {
        return Err(Error::Timeout("FT_ReadPipe"));
    }
    Ok(until.saturating_duration_since(now))
}

// SAFETY: event belongs to the outstanding request and stays live throughout.
unsafe fn wait(event: Handle, deadline: Instant, drain: Option<&Drain<'_>>) -> Result<()> {
    loop {
        let left = wait_interval(Instant::now(), deadline, drain)?;
        // Round up to the next millisecond. The wait never exceeds WAIT_MS.
        let ms = left.as_nanos().div_ceil(1_000_000) as u32;
        // SAFETY: the caller retains the initialized OVERLAPPED and event.
        match unsafe { WaitForSingleObject(event, ms) } {
            WAIT_OBJECT_0 => return Ok(()),
            WAIT_TIMEOUT => continue,
            _ => return Err(Error::Timeout("FT_ReadPipe")),
        }
    }
}

type EventOp = unsafe extern "system" fn(Handle, *mut OVERLAPPED) -> Status;

pub(super) struct InitRead {
    // One Api per connect. Cleanup or completion failures can rule out a
    // reset even when the primary error returned to the caller is a timeout.
    reset_safe: Cell<bool>,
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
    pub(super) fn reset_safe(&self) -> bool {
        self.reset_safe.get()
    }

    fn record_cleanup(&self, code: Status) -> Status {
        if code != 0 {
            self.reset_safe.set(false);
        }
        code
    }

    pub(super) fn load(dll: &Library) -> Result<Self> {
        // SAFETY: Windows ftd3xx.h uses WINAPI, DWORD counts and a Windows OVERLAPPED.
        // This table is private to the Api that retains the loaded D3XX module.
        unsafe {
            Ok(Self {
                reset_safe: Cell::new(true),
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
            let deadline = Instant::now() + Duration::from_millis(WAIT_MS.into());
            // SAFETY: D3XX owns this event until FT_ReleaseOverlapped below.
            forced = unsafe { wait(event, deadline, drain) }.err();
            if forced.is_some() {
                // SAFETY: the request stays live across cancellation on its own endpoint.
                self.record_cleanup(unsafe { abort(handle, INPUT) });
            }
            // An abort (even FT_OK) does not prove completion. Never unwind, return
            // or release any storage while Windows may still access it.
            let mut poll = false;
            loop {
                if forced.is_some()
                    // SAFETY: the event stays live even if cancellation failed.
                    && unsafe { WaitForSingleObject(event, INFINITE) } != WAIT_OBJECT_0
                {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }
                // After a spurious notification, poll without blocking past the deadline.
                // Once cancelled we must wait for completion regardless of the deadline.
                let blocking = i32::from(!poll || forced.is_some());
                // SAFETY: same handle and stable request as submitted, writable count.
                code = unsafe { (self.result)(handle, request, &raw mut count, blocking) };
                if !matches!(code, PENDING | INCOMPLETE) {
                    break;
                }
                poll = true;
                std::thread::sleep(Duration::from_millis(1));
                if forced.is_none()
                    && let Err(error) = wait_interval(Instant::now(), deadline, drain)
                {
                    forced = Some(error);
                    // SAFETY: still pending, with all submission storage retained.
                    self.record_cleanup(unsafe { abort(handle, INPUT) });
                }
            }
        }
        // SAFETY: submission failed, completed immediately, or completion was confirmed.
        let release = status(
            self.record_cleanup(unsafe { (self.release)(handle, request) }),
            "FT_ReleaseOverlapped",
        );
        if let Some(error) = forced {
            // Completion may win the cancellation race. Only FT_OK, FT_TIMEOUT
            // and FT_OPERATION_ABORTED are expected on a still usable handle.
            if !matches!(code, 0 | 19 | 20) {
                self.reset_safe.set(false);
            }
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
