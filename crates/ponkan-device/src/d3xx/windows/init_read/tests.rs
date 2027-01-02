use super::*;
use crate::d3xx::initial::DRAIN_LIMIT;
use std::{
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Threading::{CreateEventW, SetEvent},
};

#[derive(Default)]
struct Fake {
    submit: Status,
    completion: Status,
    abort_status: Status,
    release_status: Status,
    cleanup_ok: bool,
    empty: bool,
    stop_on_submit: Option<std::sync::Arc<AtomicBool>>,
    ready: bool,
    event: Handle,
    calls: Vec<&'static str>,
}

impl Fake {
    fn run(&mut self, drain: bool) -> Result<usize> {
        let stop = AtomicBool::new(false);
        let context = Drain {
            stop: &stop,
            deadline: Instant::now() + DRAIN_LIMIT,
        };
        self.run_with(drain.then_some(&context))
    }

    fn run_with(&mut self, drain: Option<&Drain<'_>>) -> Result<usize> {
        let api = InitRead {
            cleanup_ok: Cell::new(true),
            init,
            read,
            result,
            release,
        };
        // SAFETY: the callbacks below use this fake exclusively for this request.
        let result = unsafe { api.run(ptr::from_mut(self).cast(), &mut [0; 16], drain, abort) };
        self.cleanup_ok = api.cleanup_ok();
        result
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
    _: *mut OVERLAPPED,
) -> Status {
    // SAFETY: both pointers are live for this synchronous callback.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("submit");
        if let Some(stop) = &fake.stop_on_submit {
            stop.store(true, Ordering::Release);
        }
        *count = if fake.empty { 0 } else { 4 };
        fake.submit
    }
}

unsafe extern "system" fn result(h: Handle, _: *mut OVERLAPPED, count: *mut u32, _: i32) -> Status {
    // SAFETY: run owns the fake and result storage until this callback returns.
    unsafe {
        let fake = &mut *h.cast::<Fake>();
        fake.calls.push("result");
        *count = if fake.empty { 0 } else { 8 };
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
        fake.release_status
    }
}

#[test]
fn cleanup_failure_blocks_reset_without_replacing_the_config_timeout() {
    for (abort_status, release_status) in [(0, 0), (32, 0), (0, 32)] {
        let mut fake = Fake {
            submit: PENDING,
            ready: true,
            completion: 19,
            abort_status,
            release_status,
            ..Fake::default()
        };
        assert!(matches!(
            fake.run(false),
            Err(Error::Timeout("D3XX bulk read"))
        ));
        assert_eq!(fake.cleanup_ok, abort_status == 0 && release_status == 0);
    }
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
fn short_data_is_drained_until_empty_and_aborted_once() {
    let stop = AtomicBool::new(false);
    let drain = Drain {
        stop: &stop,
        deadline: Instant::now() + DRAIN_LIMIT,
    };
    let mut lengths = [908, 8190, 0].into_iter();
    drain.until_empty(|| Ok(lengths.next().unwrap())).unwrap();
    assert_eq!(lengths.len(), 0);
    for submit in [0, PENDING] {
        for abort_status in [0, 32] {
            let mut fake = Fake {
                submit,
                ready: true,
                empty: true,
                abort_status,
                ..Fake::default()
            };
            let result = fake.run(true);
            if abort_status == 0 {
                assert_eq!(result.unwrap(), 0);
            } else {
                assert!(matches!(
                    result,
                    Err(Error::D3xx {
                        function: "FT_AbortPipe",
                        code: 32
                    })
                ));
            }
            assert!(fake.calls.ends_with(&["release", "abort"]));
            assert_eq!(
                fake.calls.iter().filter(|&&call| call == "abort").count(),
                1
            );
        }
    }
}

#[test]
fn pending_drain_is_cancelled_and_reaped_on_stop_or_deadline() {
    for requested in [true, false] {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let mut fake = Fake {
            submit: PENDING,
            completion: 20,
            stop_on_submit: requested.then(|| stop.clone()),
            ..Fake::default()
        };
        let drain = Drain {
            stop: &stop,
            deadline: Instant::now() + Duration::from_millis(100),
        };
        let result = fake.run_with(Some(&drain));
        if requested {
            assert!(matches!(result, Err(Error::Stopped)));
        } else {
            assert!(matches!(result, Err(Error::Timeout("drain"))));
        }
        assert_eq!(fake.calls, ["init", "submit", "abort", "result", "release"]);
    }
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
        assert_eq!(fake.cleanup_ok, abort_status == 0);
        assert_eq!(fake.calls, ["init", "submit", "abort", "result", "release"]);
    }
}
