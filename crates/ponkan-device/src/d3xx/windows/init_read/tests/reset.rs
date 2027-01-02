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
        // SAFETY: the drain request provides a writable DWORD.
        unsafe { count.write(0) };
        return 0;
    }
    fake.calls.push("config");
    if let Some(timeout) = &fake.config_timeout
        && fake.calls.iter().filter(|&&call| call == "config").count() == timeout.request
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
    _: Handle,
    _: u8,
    _: *mut u8,
    len: u32,
    written: *mut u32,
    _: *mut OVERLAPPED,
) -> Status {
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
    extern "system" fn close(_: Handle) -> Status {
        0
    }
    extern "system" fn descriptor(_: Handle, _: *mut crate::d3xx::DeviceDescriptor) -> Status {
        32
    }
    extern "system" fn string(_: Handle, _: u8, _: *mut crate::d3xx::StringDescriptor) -> Status {
        32
    }
    extern "system" fn stream(_: Handle, _: u8, _: u8, _: u8, _: u32) -> Status {
        32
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

#[test]
fn reset_only_after_first_config_timeout_and_successful_cleanup() {
    for (request, abort, release, expected) in
        [(1, 0, 0, 1), (1, 32, 0, 0), (1, 0, 32, 0), (2, 0, 0, 0)]
    {
        let api = api();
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
        let mut device = Device {
            api: &api,
            handle: ptr::from_mut(&mut fake).cast(),
            configured: false,
        };
        let result = device.initialize(&AtomicBool::new(false), &mut PortReset::Allowed);
        drop(device);
        assert!(matches!(result, Err(Error::Timeout("D3XX bulk read"))));
        assert_eq!(
            fake.calls.iter().filter(|&&call| call == "config").count(),
            request
        );
        assert_eq!(
            fake.calls.iter().filter(|&&call| call == "reset").count(),
            expected
        );
        let end = if expected == 1 {
            &["result", "release", "abort", "reset"][..]
        } else {
            &["result", "release", "abort"][..]
        };
        assert!(fake.calls.ends_with(end), "{:?}", fake.calls);
    }
}
