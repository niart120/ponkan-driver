use super::*;
use std::ptr;
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{CreateEventW, SetEvent},
};

#[test]
fn config_accepts_short_responses_but_never_truncates_a_long_transfer() {
    let packet = [0x5a; CONFIG_TRANSFER];
    for n in [4, 6, 8, 16] {
        let mut response = [0; 16];
        assert_eq!(copy_config(&packet[..n], &mut response).unwrap(), n);
        assert_eq!(response[..n], packet[..n]);
    }
    for n in [17, 512, 1024] {
        let mut response = [0; 16];
        assert!(matches!(
            copy_config(&packet[..n], &mut response),
            Err(Error::InvalidResponse)
        ));
        assert_eq!(response, [0; 16]);
    }
}

#[derive(Default)]
struct Fake {
    submit: Status,
    completion: Status,
    abort_status: Status,
    ready: bool,
    event: Handle,
    calls: Vec<&'static str>,
}

impl Fake {
    fn run(&mut self, drain: bool) -> Result<usize> {
        let api = InitRead {
            init,
            read,
            result,
            release,
        };
        // SAFETY: the callbacks below use this fake exclusively for this request.
        unsafe { api.run(ptr::from_mut(self).cast(), &mut [0; 16], drain, abort) }
    }
}

unsafe extern "system" fn init(h: Handle, ov: *mut OVERLAPPED) -> Status {
    // SAFETY: the test passes a live Fake and a writable OVERLAPPED.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("init");
        fake.event = CreateEventW(ptr::null(), 1, i32::from(fake.ready), ptr::null());
        (*ov).hEvent = fake.event;
        if fake.event.is_null() { 32 } else { 0 }
    }
}

unsafe extern "system" fn read(
    h: Handle,
    _: u8,
    _: *mut u8,
    _: u32,
    count: *mut u32,
    _: Handle,
) -> Status {
    // SAFETY: both pointers are live for this synchronous callback.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("submit");
        *count = 4;
        fake.submit
    }
}

unsafe extern "system" fn result(h: Handle, _: *mut OVERLAPPED, count: *mut u32, _: i32) -> Status {
    // SAFETY: run owns the fake and result storage until this callback returns.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("result");
        *count = 8;
        fake.completion
    }
}

unsafe extern "system" fn abort(h: Handle, pipe: u8) -> Status {
    // SAFETY: the fake is live, and the pending case still owns its event.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls
            .push(if pipe == INPUT { "abort" } else { "wrong pipe" });
        if !fake.event.is_null() {
            SetEvent(fake.event);
        }
        fake.abort_status
    }
}

unsafe extern "system" fn release(h: Handle, _: *mut OVERLAPPED) -> Status {
    // SAFETY: the event was created by init and belongs to this fake.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("release");
        CloseHandle(fake.event);
        fake.event = ptr::null_mut();
    }
    0
}

#[test]
fn immediate_and_pending_reads_release_once() {
    let mut fake = Fake::default();
    assert_eq!(fake.run(false).unwrap(), 4);
    assert_eq!(fake.calls, ["init", "submit", "release"]);
    let mut fake = Fake {
        submit: PENDING,
        ready: true,
        ..Fake::default()
    };
    assert_eq!(fake.run(false).unwrap(), 8);
    assert_eq!(fake.calls, ["init", "submit", "result", "release"]);
}

#[test]
fn only_driver_timeout_during_drain_can_continue_after_successful_abort() {
    for (drain, abort_status, expected) in [(true, 0, 0), (false, 0, 19), (true, 32, 32)] {
        let mut fake = Fake {
            submit: PENDING,
            ready: true,
            completion: 19,
            abort_status,
            ..Fake::default()
        };
        let result = fake.run(drain);
        match expected {
            0 => assert_eq!(result.unwrap(), 0),
            19 => assert!(matches!(result, Err(Error::Timeout(_)))),
            _ => assert!(matches!(
                result,
                Err(Error::D3xx {
                    function: "FT_AbortPipe",
                    code: 32
                })
            )),
        }
        assert_eq!(fake.calls, ["init", "submit", "result", "release", "abort"]);
    }
}

#[test]
fn failed_submission_keeps_original_error() {
    let mut fake = Fake {
        submit: 32,
        abort_status: 2,
        ..Fake::default()
    };
    assert!(matches!(fake.run(false), Err(Error::D3xx { code: 32, .. })));
    assert_eq!(fake.calls, ["init", "submit", "release", "abort"]);
}

#[test]
fn host_timeout_reaps_before_release_even_if_abort_fails_or_completion_wins() {
    for (abort_status, completion) in [(0, 20), (32, 0)] {
        let mut fake = Fake {
            submit: PENDING,
            abort_status,
            completion,
            ..Fake::default()
        };
        assert!(matches!(fake.run(true), Err(Error::Timeout("FT_ReadPipe"))));
        assert_eq!(fake.calls, ["init", "submit", "abort", "result", "release"]);
    }
}
