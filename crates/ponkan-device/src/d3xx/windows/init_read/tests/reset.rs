//! Exercise the actual Windows initialization sequence with an already verified fake handle.
use super::*;
use crate::d3xx::{
    Api, HandleOps,
    firmware::SetupPacket,
    windows::{Io, WinLibrary, recovery::PortReset},
};

pub(super) struct ConfigTimeout {
    request: usize,
    abort: Status,
    release: Status,
}

unsafe extern "system" fn read_config(
    h: Handle,
    _: u8,
    _: *mut u8,
    len: u32,
    count: *mut u32,
    _: *mut OVERLAPPED,
) -> Status {
    // SAFETY: h points to the exclusive Fake for this test. The caller owns the count.
    let fake = unsafe { &mut *h.cast::<Fake>() };
    if len == 0x100000 {
        fake.calls.push("drain");
        fake.drains += 1;
        if fake.expire_drain == Some(fake.drains) {
            std::thread::sleep(DRAIN_LIMIT);
        }
        // SAFETY: the drain request provides a writable DWORD.
        unsafe { count.write(0) };
        return 0;
    }
    if len != 1024 {
        return 32;
    }
    fake.calls.push("config");
    fake.config_reads += 1;
    if let Some(timeout) = &fake.config_timeout
        && fake.config_reads == timeout.request
    {
        fake.abort_status = timeout.abort;
        fake.release_status = timeout.release;
        return PENDING;
    }
    // SAFETY: configuration reads use a zero-initialized buffer of at least 8 bytes.
    unsafe { count.write(8) };
    0
}

unsafe extern "system" fn reset(h: Handle) -> Status {
    // SAFETY: the test owns the Fake until Device has been dropped.
    unsafe { (*h.cast::<Fake>()).calls.push("reset") };
    0
}

unsafe extern "system" fn write(
    h: Handle,
    _: u8,
    data: *mut u8,
    len: u32,
    written: *mut u32,
    _: *mut OVERLAPPED,
) -> Status {
    // SAFETY: the synchronous caller holds the fake and the command until return.
    let fake = unsafe { &mut *h.cast::<Fake>() };
    // SAFETY: the command contains len initialized bytes.
    match unsafe { std::slice::from_raw_parts(data, len as usize) } {
        [0x43, 0, 0, 0] => fake.calls.push("firmware"),
        [0x98, 0x05, 0x9f, 0] => fake.calls.push("query"),
        _ => {}
    }
    // SAFETY: the synchronous caller supplies the output DWORD.
    unsafe { written.write(len) };
    0
}

unsafe extern "system" fn control(
    _: Handle,
    _: SetupPacket,
    _: *mut u8,
    len: u32,
    received: *mut u32,
) -> Status {
    // SAFETY: the control transfer supplies the output DWORD.
    unsafe { received.write(len) };
    0
}

fn api() -> Api {
    extern "system" fn count(_: *mut u32) -> Status {
        32
    }
    extern "system" fn detail(
        _: u32,
        _: *mut u32,
        _: *mut u32,
        _: *mut u32,
        _: *mut u32,
        _: *mut u8,
        _: *mut u8,
        _: *mut Handle,
    ) -> Status {
        32
    }
    extern "system" fn create(_: Handle, _: u32, _: *mut Handle) -> Status {
        32
    }
    unsafe extern "system" fn close(h: Handle) -> Status {
        // SAFETY: Device is dropped before the test releases the fake.
        unsafe { (*h.cast::<Fake>()).calls.push("close") };
        0
    }
    extern "system" fn descriptor(_: Handle, _: *mut crate::d3xx::DeviceDescriptor) -> Status {
        32
    }
    extern "system" fn string(_: Handle, _: u8, _: *mut crate::d3xx::StringDescriptor) -> Status {
        32
    }
    unsafe extern "system" fn stream(h: Handle, _: u8, _: u8, _: u8, _: u32) -> Status {
        // SAFETY: Device exclusively owns the fake for this call.
        unsafe { (*h.cast::<Fake>()).calls.push("stream") };
        0
    }
    extern "system" fn timeout(_: Handle, _: u8, _: u32) -> Status {
        0
    }
    Api {
        count,
        detail,
        handles: HandleOps { create, close },
        descriptor,
        string,
        control,
        abort,
        stream,
        io: Io {
            timeout,
            reset_port: reset,
            write,
            read_ex: read,
            init_read: InitRead {
                read: read_config,
                ..Fake::api()
            },
        },
        _library: WinLibrary::this().unwrap().into(),
    }
}

fn initialize(fake: &mut Fake) -> Result<()> {
    let api = api();
    let mut device = Device {
        api: &api,
        handle: ptr::from_mut(fake).cast(),
        configured: false,
    };
    device.initialize(&AtomicBool::new(false), &mut PortReset::Allowed)
}

#[test]
fn drain_before_firmware_query_and_set_stream_once() {
    let mut fake = Fake::default();
    initialize(&mut fake).unwrap();
    assert_eq!(
        fake.calls,
        [
            "init", "drain", "release", "abort", "init", "config", "release", "firmware", "init",
            "drain", "release", "abort", "query", "init", "config", "release", "stream", "abort",
            "close",
        ]
    );
}

#[test]
fn only_first_drain_deadline_can_reset() {
    for request in [1, 2] {
        let mut fake = Fake {
            expire_drain: Some(request),
            ..Fake::default()
        };
        assert!(matches!(
            initialize(&mut fake),
            Err(Error::Timeout("drain"))
        ));
        assert_eq!(fake.drains, request);
        assert_eq!(fake.calls.contains(&"reset"), request == 1);
        assert_eq!(fake.calls.last(), Some(&"close"));
    }
}

#[test]
fn reset_only_after_first_config_timeout_and_successful_cleanup() {
    for (request, abort, release, expected) in
        [(1, 0, 0, 1), (1, 32, 0, 0), (1, 0, 32, 0), (2, 0, 0, 0)]
    {
        let mut fake = Fake {
            ready: true,
            completion: 19,
            config_timeout: Some(ConfigTimeout {
                request,
                abort,
                release,
            }),
            ..Fake::default()
        };
        let result = initialize(&mut fake);
        assert!(matches!(result, Err(Error::Timeout("D3XX bulk read"))));
        assert_eq!(fake.config_reads, request);
        assert_eq!(
            fake.calls.iter().filter(|&&call| call == "reset").count(),
            expected
        );
        let end = if expected == 1 {
            &["result", "release", "abort", "reset", "close"][..]
        } else {
            &["result", "release", "abort", "close"][..]
        };
        assert!(fake.calls.ends_with(end), "{:?}", fake.calls);
    }
}
