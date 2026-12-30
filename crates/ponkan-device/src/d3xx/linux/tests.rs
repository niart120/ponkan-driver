use super::read::{Overlapped, Read};
use super::*;
use crate::d3xx::{Api, DeviceDescriptor, DeviceInfo, StringDescriptor, firmware::SetupPacket};
use std::{
    cell::RefCell,
    ffi::c_void,
    mem::offset_of,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[test]
fn linux_transfer_layout() {
    assert_eq!((size_of::<PipeConfig>(), align_of::<PipeConfig>()), (20, 4));
    assert_eq!(offset_of!(PipeConfig, urb_count), 8);
    assert_eq!(offset_of!(PipeConfig, buffer_count), 10);
    assert_eq!(offset_of!(PipeConfig, buffer_size), 12);
    assert_eq!(offset_of!(PipeConfig, streaming_size), 16);
    assert_eq!(
        (size_of::<TransferConfig>(), align_of::<TransferConfig>()),
        (56, 4)
    );
    assert_eq!(offset_of!(TransferConfig, pipes), 4);
    assert_eq!(offset_of!(TransferConfig, stop_on_underrun), 44);
    assert_eq!(offset_of!(TransferConfig, bit_bang), 48);
    assert_eq!(offset_of!(TransferConfig, keep_after_reopen), 52);
}

#[test]
#[ignore = "requires Linux D3XX, a visible USB bus and no Ponkan board"]
fn real_library_without_board() -> Result<()> {
    let _serial = crate::tests::RESERVATION_TESTS.lock().unwrap();
    assert!(
        std::fs::read_dir("/dev/bus/usb")
            .expect("USB bus directory is inaccessible")
            .any(|entry| entry.is_ok_and(|bus| bus.path().is_dir())),
        "no USB bus visible"
    );
    assert!(crate::enumerate()?.is_empty());
    assert!(matches!(board().connect(), Err(Error::Disconnected)));
    assert!(crate::enumerate()?.is_empty());
    let _reservation = crate::Reservation::acquire()?;
    let api = Api::load()?;
    let mut version = 0;
    // SAFETY: FT_GetLibraryVersion writes one DWORD and api keeps the module loaded.
    let code = unsafe {
        let get = api
            ._library
            .get::<unsafe extern "C" fn(*mut u32) -> Status>(b"FT_GetLibraryVersion\0")
            .map_err(Error::Library)?;
        get(&mut version)
    };
    status(code, "FT_GetLibraryVersion")?;
    println!("FT_GetLibraryVersion = 0x{version:08x}");
    api.handles.configure()?;
    let mut cfg = TransferConfig {
        size: size_of::<TransferConfig>() as u16,
        ..Default::default()
    };
    // SAFETY: same FIFO, a live module and a writable, sized FT_TRANSFER_CONF.
    let code = unsafe { (api.handles.get)(&mut cfg, 0) };
    status(code, "FT_GetTransferParams")?;
    assert_eq!(cfg.stop_on_underrun, 1);
    Ok(())
}

#[derive(Default)]
struct Fake {
    calls: Vec<&'static str>,
    duplicate_flags: Option<u32>,
    stop_on_set: Option<Arc<AtomicBool>>,
    enabled: bool,
    get_error: Status,
    set_error: Status,
    open_error: Status,
    submit_status: Option<Status>,
    completion_count: u32,
    incomplete: bool,
    release_status: Status,
    timeout_error: Status,
    read_status: Status,
    received: u32,
    millis: u32,
    abort_status: Status,
    short_write: bool,
    delay: Duration,
}

// The real worker owns every call on the same thread. Never unwind through a C callback.
thread_local! { static FAKE: RefCell<Fake> = RefCell::default(); }

fn record(call: &'static str) {
    FAKE.with_borrow_mut(|f| f.calls.push(call));
}

unsafe extern "C" fn get(config: *mut TransferConfig, fifo: u32) -> Status {
    record("get");
    // SAFETY: configure supplies an exclusive SDK struct for this call.
    let cfg = unsafe { &mut *config };
    if fifo != 0 || cfg.size != 56 {
        return 6;
    }
    cfg.pipes[0].buffer_size = 32768;
    cfg.stop_on_underrun = FAKE.with_borrow(|f| f.enabled.into());
    FAKE.with_borrow(|f| f.get_error)
}

unsafe extern "C" fn set(config: *mut TransferConfig, fifo: u32) -> Status {
    record("set");
    // SAFETY: configure retains the struct written by get.
    let cfg = unsafe { &*config };
    if fifo != 0 || cfg.stop_on_underrun != 1 || cfg.pipes[0].buffer_size != 32768 {
        return 6;
    }
    FAKE.with_borrow(|f| {
        if let Some(stop) = &f.stop_on_set {
            stop.store(true, Ordering::Release);
        }
        f.set_error
    })
}

unsafe extern "system" fn open(_: *mut c_void, flag: u32, out: *mut Handle) -> Status {
    record("open");
    let error = FAKE.with_borrow(|f| f.open_error);
    if error != 0 {
        return error;
    }
    if flag != 1 {
        return 6;
    }
    // SAFETY: HandleOps::open supplies a writable pointer. The fake handle is never dereferenced.
    unsafe { out.write(ptr::dangling_mut()) };
    0
}

unsafe extern "system" fn close(_: Handle) -> Status {
    record("close");
    0
}

unsafe extern "system" fn descriptor(_: Handle, out: *mut DeviceDescriptor) -> Status {
    record("descriptor");
    // SAFETY: verify_product supplies an initialized writable descriptor.
    unsafe {
        (*out).vendor = 0x0403;
        (*out).product = 0x601e;
        (*out).product_index = 2;
    }
    0
}

unsafe extern "system" fn string(_: Handle, index: u8, out: *mut StringDescriptor) -> Status {
    if index != 2 {
        return 6;
    }
    // SAFETY: verify_product supplies initialized storage for 256 UTF-16 units.
    let product = unsafe { &mut *out };
    product.kind = 3;
    product.length = 14;
    for (dst, src) in product.text.iter_mut().zip("N3DSXL".encode_utf16()) {
        *dst = src;
    }
    0
}

unsafe extern "C" fn timeout(_: Handle, pipe: u8, millis: u32) -> Status {
    if pipe != 0x82 || millis == 0 {
        return 6;
    }
    FAKE.with_borrow_mut(|f| {
        f.millis = millis;
        f.timeout_error
    })
}

unsafe extern "C" fn init(_: Handle, _: *mut Overlapped) -> Status {
    record("init");
    0
}

unsafe extern "C" fn submit(
    _: Handle,
    fifo: u8,
    _: *mut u8,
    len: u32,
    _: *mut u32,
    _: *mut Overlapped,
) -> Status {
    record("read");
    if fifo != 0 {
        return 6;
    }
    FAKE.with_borrow_mut(|f| {
        f.completion_count = if len == 0x100000 { 0 } else { f.received };
        f.submit_status.unwrap_or(24)
    })
}

unsafe extern "C" fn result(_: Handle, _: *mut Overlapped, count: *mut u32, wait: u32) -> Status {
    record("result");
    if wait != 1 {
        return 6;
    }
    FAKE.with_borrow_mut(|f| {
        if std::mem::take(&mut f.incomplete) {
            25
        } else {
            std::thread::sleep(f.delay);
            // SAFETY: read_fifo keeps this output writable through completion.
            unsafe { count.write(f.completion_count) };
            f.read_status
        }
    })
}

unsafe extern "C" fn release(_: Handle, _: *mut Overlapped) -> Status {
    record("release");
    FAKE.with_borrow(|f| f.release_status)
}

unsafe extern "C" fn write(
    _: Handle,
    fifo: u8,
    _: *mut u8,
    len: u32,
    count: *mut u32,
    ms: u32,
) -> Status {
    record("write");
    if fifo != 0 || ms != 200 {
        return 6;
    }
    // SAFETY: write supplies a writable count for this synchronous call.
    unsafe {
        count.write(if FAKE.with_borrow(|f| f.short_write) {
            0
        } else {
            len
        })
    };
    0
}

unsafe extern "system" fn abort(_: Handle, pipe: u8) -> Status {
    record(match pipe {
        0x82 => "abort in",
        0x02 => "abort out",
        _ => "invalid",
    });
    FAKE.with_borrow(|f| f.abort_status)
}

unsafe extern "system" fn stream(_: Handle, out: u32, input: u32, pipe: u8, len: u32) -> Status {
    record("stream");
    if (out, input, pipe, len) == (0, 0, 0x82, 555008) {
        0
    } else {
        6
    }
}

unsafe extern "system" fn count(out: *mut u32) -> Status {
    record("list");
    let duplicate = FAKE.with_borrow(|f| f.duplicate_flags.is_some());
    // SAFETY: inventory supplies a writable count.
    unsafe { out.write(1 + u32::from(duplicate)) };
    0
}
unsafe extern "system" fn detail(
    index: u32,
    flags: *mut u32,
    _: *mut u32,
    id: *mut u32,
    _: *mut u32,
    serial: *mut u8,
    product: *mut u8,
    _: *mut Handle,
) -> Status {
    let row_flags = match index {
        0 => 0,
        1 => FAKE.with_borrow(|f| f.duplicate_flags.unwrap_or_default()),
        _ => return 6,
    };
    // SAFETY: inventory supplies writable flags, ID and separate 256-byte string buffers.
    unsafe {
        flags.write(row_flags);
        id.write(0x0403601e);
        serial.copy_from_nonoverlapping(c"board".as_ptr().cast(), 6);
        product.copy_from_nonoverlapping(c"N3DSXL".as_ptr().cast(), 7);
    }
    0
}
unsafe extern "system" fn control(
    _: Handle,
    _: SetupPacket,
    _: *mut u8,
    _: u32,
    out: *mut u32,
) -> Status {
    // SAFETY: get_status provides a writable count and a zeroed two-byte response.
    unsafe { out.write(2) };
    0
}

fn api() -> Api {
    FAKE.set(Fake::default());
    Api {
        count,
        detail,
        handles: Handles {
            raw: HandleOps {
                create: open,
                close,
            },
            get,
            set,
        },
        descriptor,
        string,
        control,
        abort,
        stream,
        io: Io {
            read: Read {
                timeout,
                init,
                submit,
                result,
                release,
            },
            write,
        },
        _library: libloading::os::unix::Library::this().into(),
    }
}

fn board() -> DeviceInfo {
    DeviceInfo {
        index: 0,
        location: 1,
        product: "N3DSXL",
        serial: c"board".into(),
        id: 0x0403601e,
    }
}

#[test]
fn release_follows_completion_and_only_read_timeouts_can_end_drain() -> Result<()> {
    let api = api();
    let stop = AtomicBool::new(false);
    let device = api.open_checked(&board(), &stop)?;
    FAKE.with_borrow_mut(|f| {
        f.calls.clear();
        f.submit_status = Some(0);
        f.incomplete = true;
        f.received = 6;
    });
    assert_eq!(device.read_config(&mut [0; 16])?, 6);
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["init", "read", "result", "result", "release"]);
        f.calls.clear();
        f.submit_status = Some(4);
    });
    assert!(matches!(
        device.read_config(&mut [0; 16]),
        Err(Error::D3xx { code: 4, .. })
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["init", "read", "release", "abort in"]);
        f.submit_status = None;
        f.release_status = 19;
    });
    assert!(matches!(
        device.drain(&stop, Instant::now()),
        Err(Error::Timeout("FT_ReleaseOverlapped"))
    ));
    FAKE.with_borrow_mut(|f| f.timeout_error = 19);
    assert!(matches!(
        device.drain(&stop, Instant::now()),
        Err(Error::Timeout("FT_SetPipeTimeout"))
    ));
    Ok(())
}

#[test]
fn duplicate_after_selection_prevents_configuration_and_open() -> Result<()> {
    let api = api();
    let selected = api.list()?.pop().unwrap();
    for flags in [0, 1] {
        FAKE.with_borrow_mut(|f| {
            f.calls.clear();
            f.duplicate_flags = Some(flags);
        });
        assert!(matches!(
            api.connect(&selected, &AtomicBool::new(false)),
            Err(Error::Disconnected)
        ));
        FAKE.with_borrow(|f| assert_eq!(f.calls, ["list"]));
    }
    Ok(())
}

#[test]
fn connect_checks_identity_and_never_retries_create() -> Result<()> {
    let api = api();
    let stop = AtomicBool::new(false);
    let mut stale = board();
    stale.serial = c"other".into();
    assert!(matches!(
        api.connect(&stale, &stop),
        Err(Error::Disconnected)
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["list"]);
        f.calls.clear();
        f.open_error = 3;
    });
    assert!(matches!(
        api.connect(&board(), &stop),
        Err(Error::D3xx {
            function: "FT_Create",
            code: 3
        })
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["list", "get", "set", "open"]);
        f.calls.clear();
        f.open_error = 0;
        f.received = 4;
    });
    let device = api.connect(&board(), &stop)?;
    drop(device);
    FAKE.with_borrow(|f| {
        assert!(
            f.calls
                .ends_with(&["stream", "abort in", "stream", "abort in", "close"])
        );
    });
    Ok(())
}

#[test]
fn stop_during_configuration_skips_create_and_releases_the_lock() -> Result<()> {
    let api = api();
    let stop = Arc::new(AtomicBool::new(false));
    FAKE.with_borrow_mut(|f| f.stop_on_set = Some(Arc::clone(&stop)));
    assert!(matches!(
        api.open_checked(&board(), &stop),
        Err(Error::Stopped)
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["get", "set"]);
        f.calls.clear();
        f.stop_on_set = None;
    });
    drop(api.open_checked(&board(), &AtomicBool::new(false))?);
    FAKE.with_borrow(|f| assert_eq!(f.calls, ["get", "set", "open", "descriptor", "close"]));
    Ok(())
}

#[test]
fn settings_are_preserved_and_only_changed_before_open() {
    let api = api();
    let stop = AtomicBool::new(true);
    assert!(matches!(
        api.open_checked(&board(), &stop),
        Err(Error::Stopped)
    ));
    stop.store(false, Ordering::Release);
    FAKE.with_borrow_mut(|f| f.get_error = 4);
    assert!(matches!(
        api.open_checked(&board(), &stop),
        Err(Error::D3xx {
            function: "FT_GetTransferParams",
            code: 4
        })
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["get"]);
        f.calls.clear();
        f.get_error = 0;
        f.set_error = 4;
    });
    assert!(matches!(
        api.open_checked(&board(), &stop),
        Err(Error::D3xx {
            function: "FT_SetTransferParams",
            code: 4
        })
    ));
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.calls, ["get", "set"]);
        f.calls.clear();
        f.enabled = true;
    });
    let mut other = board();
    other.product = "N3DSXL.2";
    assert!(matches!(
        api.open_checked(&other, &stop),
        Err(Error::Disconnected)
    ));
    FAKE.with_borrow(|f| assert_eq!(f.calls, ["get", "open", "descriptor", "close"]));
}

#[test]
fn fifo_transfers_and_endpoint_cleanup() -> Result<()> {
    let api = api();
    let mut device = api.open_checked(&board(), &AtomicBool::new(false))?;
    device.write(&[1; 4])?;
    FAKE.with_borrow_mut(|f| f.short_write = true);
    assert!(matches!(device.write(&[1; 4]), Err(Error::InvalidResponse)));
    FAKE.with_borrow_mut(|f| f.received = 4);
    assert_eq!(device.read_config(&mut [0; 16])?, 4);
    device.set_stream()?;
    device.configured = true;
    assert_eq!(device.read_transfer(&mut [0; 16])?, 4);
    FAKE.with_borrow_mut(|f| {
        assert_eq!(f.millis, 200);
        f.received = 17;
    });
    assert!(matches!(
        device.read_transfer(&mut [0; 16]),
        Err(Error::InvalidResponse)
    ));
    drop(device);
    FAKE.with_borrow(|f| {
        assert_eq!(
            f.calls,
            [
                "get",
                "set",
                "open",
                "descriptor",
                "write",
                "write",
                "abort out",
                "init",
                "read",
                "result",
                "release",
                "stream",
                "init",
                "read",
                "result",
                "release",
                "init",
                "read",
                "result",
                "release",
                "abort in",
                "close"
            ]
        )
    });
    Ok(())
}

#[test]
fn only_drain_accepts_a_driver_timeout_after_successful_abort() -> Result<()> {
    let api = api();
    let stop = AtomicBool::new(false);
    let device = api.open_checked(&board(), &stop)?;
    FAKE.with_borrow_mut(|f| f.read_status = 19);
    device.drain(&stop, Instant::now())?;
    FAKE.with_borrow_mut(|f| f.abort_status = 4);
    assert!(matches!(
        device.drain(&stop, Instant::now()),
        Err(Error::D3xx {
            function: "FT_AbortPipe",
            code: 4
        })
    ));
    assert!(matches!(
        device.read_config(&mut [0; 16]),
        Err(Error::Timeout("FT_GetOverlappedResult"))
    ));
    assert!(matches!(
        device.read_transfer(&mut [0; 16]),
        Err(Error::Timeout("FT_GetOverlappedResult"))
    ));
    Ok(())
}

#[test]
fn drain_bounds_each_read_and_rejects_late_completion() -> Result<()> {
    let api = api();
    let stop = AtomicBool::new(false);
    let device = api.open_checked(&board(), &stop)?;
    FAKE.with_borrow_mut(|f| f.delay = Duration::from_millis(60));
    let drain = Drain {
        stop: &stop,
        deadline: Instant::now() + Duration::from_millis(50),
    };
    assert!(matches!(
        device.read_initial(&mut [0; 8], Some(&drain)),
        Err(Error::Timeout("drain"))
    ));
    FAKE.with_borrow(|f| {
        assert!((1..=50).contains(&f.millis));
        assert_eq!(f.calls.last(), Some(&"abort in"));
    });
    Ok(())
}
