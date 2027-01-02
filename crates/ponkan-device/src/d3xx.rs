//! D3XX の機器アクセス。ハンドルの所有者と USB の呼び出しは一つの取得スレッドに限る。

use std::{
    ffi::{CStr, c_void},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
mod firmware;
mod initial;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

use crate::{DeviceInfo, Error, PRODUCTS, Result, VID, supported_product};
use libloading::Library;
pub(super) use platform::{ALLOW_EMPTY_FIRST_READ, LIBRARY_NAME};
use platform::{InitResult, StreamFlag};
use ponkan_core::protocol::TRANSFER_BYTES;

const INPUT: u8 = 0x82;
const OUTPUT: u8 = 0x02;
const SPI_ON: &[u8] = &[0x40, 0x80, 0, 0];
const SPI_OFF: &[u8] = &[0x40, 0, 0, 0];
const CONFIG_WAIT: Duration = Duration::from_millis(200);

type Handle = *mut c_void;
type Status = u32;

#[repr(C)]
#[derive(Default)]
struct DeviceDescriptor {
    length: u8,
    kind: u8,
    usb: u16,
    device_class: u8,
    subclass: u8,
    protocol: u8,
    max_packet: u8,
    vendor: u16,
    product: u16,
    revision: u16,
    manufacturer_index: u8,
    product_index: u8,
    serial_index: u8,
    configurations: u8,
}

#[repr(C)]
struct StringDescriptor {
    length: u8,
    kind: u8,
    text: [u16; 256],
}

struct Entry<'a> {
    flags: u32,
    id: u32,
    location: u32,
    name: &'a [u8],
    serial: &'a CStr,
}

// FT_Create and FT_Close have the same ABI on both platforms.
struct HandleOps {
    create: unsafe extern "system" fn(*mut c_void, u32, *mut Handle) -> Status,
    close: unsafe extern "system" fn(Handle) -> Status,
}

impl HandleOps {
    fn load(lib: &Library) -> Result<Self> {
        // SAFETY: Api owns the D3XX library for the lifetime of both symbols.
        unsafe {
            Ok(Self {
                create: *lib.get(b"FT_Create\0").map_err(Error::Library)?,
                close: *lib.get(b"FT_Close\0").map_err(Error::Library)?,
            })
        }
    }

    fn open(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Handle> {
        let (id, flag) = if !candidate.serial.is_empty() {
            (candidate.serial.as_ptr().cast_mut().cast(), 1)
        } else {
            (candidate.index as usize as *mut c_void, 0x10)
        };
        let mut handle = ptr::null_mut();
        check_stop(stop)?;
        // SAFETY: FT_Create accepts a NUL-terminated serial or an index encoded in the pointer
        // value according to flag. The serial and output pointer live through the call.
        status(unsafe { (self.create)(id, flag, &mut handle) }, "FT_Create")?;
        if handle.is_null() {
            return Err(Error::InvalidResponse);
        }
        Ok(handle)
    }

    // SAFETY: the caller must own this live handle with no outstanding transfers.
    unsafe fn close(&self, handle: Handle) {
        // SAFETY: the caller transfers exclusive ownership for the final close.
        unsafe { (self.close)(handle) };
    }
}

pub(super) struct Api {
    count: unsafe extern "system" fn(*mut u32) -> Status,
    detail: unsafe extern "system" fn(
        u32,
        *mut u32,
        *mut u32,
        *mut u32,
        *mut u32,
        *mut u8,
        *mut u8,
        *mut Handle,
    ) -> Status,
    handles: platform::Handles,
    descriptor: unsafe extern "system" fn(Handle, *mut DeviceDescriptor) -> Status,
    string: unsafe extern "system" fn(Handle, u8, *mut StringDescriptor) -> Status,
    control: firmware::ControlTransfer,
    abort: unsafe extern "system" fn(Handle, u8) -> Status,
    stream: unsafe extern "system" fn(Handle, StreamFlag, StreamFlag, u8, u32) -> Status,
    io: platform::Io,
    _library: Library,
}

fn status(code: Status, function: &'static str) -> Result<()> {
    match code {
        0 => Ok(()),
        2 | 30 => Err(Error::Disconnected),
        19 => Err(Error::Timeout(function)),
        _ => Err(Error::D3xx { function, code }),
    }
}

#[cfg(test)]
pub(super) static LOAD_ATTEMPTS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

// FT_Create takes only the serial, so even a filtered-out row can make it ambiguous.
fn check_target(
    target: &DeviceInfo,
    available: &[DeviceInfo],
    serial_excluded: bool,
) -> Result<()> {
    let found = if target.serial.is_empty() {
        available.iter().any(|item| item.matches(target))
    } else {
        !serial_excluded
            && DeviceInfo::unique_by_serial(available, target.serial())
                .is_some_and(|item| item.matches(target))
    };
    found.then_some(()).ok_or(Error::Disconnected)
}

impl Api {
    pub(super) fn load() -> Result<Self> {
        #[cfg(test)]
        LOAD_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
        let lib = platform::load_library()?;
        // SAFETY: the shared declarations follow ftd3xx.h. The system ABI is C on Linux.
        // All function pointers are private and Api retains the module until every Device is closed.
        unsafe {
            Ok(Self {
                count: *lib
                    .get(b"FT_CreateDeviceInfoList\0")
                    .map_err(Error::Library)?,
                detail: *lib
                    .get(b"FT_GetDeviceInfoDetail\0")
                    .map_err(Error::Library)?,
                handles: platform::Handles::load(&lib)?,
                descriptor: *lib
                    .get(b"FT_GetDeviceDescriptor\0")
                    .map_err(Error::Library)?,
                string: *lib
                    .get(b"FT_GetStringDescriptor\0")
                    .map_err(Error::Library)?,
                control: *lib.get(b"FT_ControlTransfer\0").map_err(Error::Library)?,
                abort: *lib.get(b"FT_AbortPipe\0").map_err(Error::Library)?,
                stream: *lib.get(b"FT_SetStreamPipe\0").map_err(Error::Library)?,
                io: platform::Io::load(&lib)?,
                _library: lib,
            })
        }
    }

    pub(super) fn list(&self) -> Result<Vec<DeviceInfo>> {
        self.scan(|_, _| {})
    }

    // Connection checks also need the rows omitted from the public list.
    fn scan(&self, mut excluded: impl FnMut(u32, Entry<'_>)) -> Result<Vec<DeviceInfo>> {
        let mut count = 0;
        // SAFETY: count points to a live writable DWORD and self keeps the module loaded.
        let code = unsafe { (self.count)(&mut count) };
        status(code, "FT_CreateDeviceInfoList")?;
        let mut found = Vec::new();
        for index in 0..count {
            let (mut flags, mut kind, mut id, mut location) = (0, 0, 0, 0);
            let mut serial = [0; 256];
            let mut description = [0; 256];
            let mut handle = ptr::null_mut();
            // SAFETY: Each DWORD and handle out-parameter has its own writable storage. Serial
            // and description buffers exceed the SDK's serial and description fields. No handle from
            // enumeration is owned or dereferenced.
            let code = unsafe {
                (self.detail)(
                    index,
                    &mut flags,
                    &mut kind,
                    &mut id,
                    &mut location,
                    serial.as_mut_ptr(),
                    description.as_mut_ptr(),
                    &mut handle,
                )
            };
            status(code, "FT_GetDeviceInfoDetail")?;
            let entry = Entry {
                flags,
                id,
                location,
                name: description.split(|c| *c == 0).next().unwrap_or_default(),
                serial: CStr::from_bytes_until_nul(&serial).map_err(|_| Error::InvalidResponse)?,
            };
            if entry.flags & 1 == 0
                && let Some(product) = supported_product((entry.id >> 16) as u16, entry.name)
            {
                found.push(DeviceInfo {
                    index,
                    serial: entry.serial.to_owned(),
                    id: entry.id,
                    location: entry.location,
                    product,
                });
            } else {
                excluded(count, entry);
            }
        }
        Ok(found)
    }

    fn open_checked(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Device<'_>> {
        let device = Device {
            api: self,
            handle: self.handles.open(candidate, stop)?,
            configured: false,
        };
        device.verify_product(candidate)?;
        Ok(device)
    }
}

pub(super) struct Device<'a> {
    api: &'a Api,
    handle: Handle,
    configured: bool,
}

impl Device<'_> {
    fn initialize_spi(&self, stop: &AtomicBool) -> InitResult<()> {
        let check = || check_stop(stop);
        check()?;
        self.write(SPI_ON)?;
        let start = std::time::Instant::now();
        self.drain(stop, start)?;
        check()?;
        std::thread::sleep(CONFIG_WAIT.saturating_sub(start.elapsed()));
        check()?;
        self.write(SPI_ON)?;
        self.write(&[0x80, 0x01, 0xab, 0x00])?;
        self.write(&[0x90, 0x08, 0x03, 0x02, 0, 0, 0, 0])?;
        let mut config = [0; 16];
        if self.read_config(&mut config)? == 0 {
            Err(Error::InvalidResponse)?;
        }
        check()?;
        self.write(&[0x80, 0x01, 0xab, 0])?;
        self.write(SPI_OFF)?;
        Ok(())
    }

    fn select_firmware(&self, stop: &AtomicBool) -> Result<()> {
        let check = || check_stop(stop);
        check()?;
        self.write(SPI_ON)?;
        self.write(&[0x43, 0, 0, 0])?;
        self.wait_for_firmware(stop)?;
        self.write(SPI_OFF)?;
        self.write(SPI_ON)?;
        // WinUSB can still deliver video queued during the firmware switch (ADR 0022).
        if platform::DRAIN_BEFORE_FIRMWARE_QUERY {
            self.drain(stop, std::time::Instant::now())?;
        }
        self.write(&[0x98, 0x05, 0x9f, 0])?;
        let mut config = [0; 16];
        let length = self.read_config(&mut config)?;
        self.write(SPI_OFF)?;
        if length < 4 {
            return Err(Error::InvalidResponse);
        }
        check()?;
        if config[3] == 0xc1 {
            // On 3D-capable boards, firmware slot 0 selects the two-screen layout.
            // cc3dsfs reasserts SPI access after the switch to enable game audio.
            self.write(SPI_ON)?;
            self.write(&[0x42, 0, 0, 0])?;
            self.wait_for_firmware(stop)?;
            self.write(SPI_ON)?;
            self.write(SPI_OFF)?;
        }

        check()
    }

    // Recheck the *opened* device. Enumeration indices can change on unplug, and even a
    // serial is not proof of a product's identity. Send no board commands until this succeeds.
    fn verify_product(&self, candidate: &DeviceInfo) -> Result<()> {
        let mut descriptor = DeviceDescriptor::default();
        // SAFETY: The live handle is owned by self; the C descriptor has the SDK layout.
        let code = unsafe { (self.api.descriptor)(self.handle, &mut descriptor) };
        status(code, "FT_GetDeviceDescriptor")?;
        if descriptor.vendor != VID
            || descriptor.product != candidate.id as u16
            || descriptor.product_index == 0
        {
            return Err(Error::Disconnected);
        }
        let mut product = StringDescriptor {
            length: 0,
            kind: 0,
            text: [0; 256],
        };
        // SAFETY: The SDK writes a descriptor into the 256-WCHAR struct for this handle.
        let code =
            unsafe { (self.api.string)(self.handle, descriptor.product_index, &mut product) };
        status(code, "FT_GetStringDescriptor")?;
        if product.matches(candidate.product) {
            Ok(())
        } else {
            Err(Error::Disconnected)
        }
    }

    fn abort(&self, pipe: u8) -> Result<()> {
        // SAFETY: Only the owner thread accesses this live handle and its bulk endpoints.
        status(
            unsafe { (self.api.abort)(self.handle, pipe) },
            "FT_AbortPipe",
        )
    }

    fn set_stream(&mut self) -> Result<()> {
        status(
            // SAFETY: handle is live, only INPUT is selected, and size is the 2D transfer length.
            unsafe { (self.api.stream)(self.handle, 0, 0, INPUT, TRANSFER_BYTES as u32) },
            "FT_SetStreamPipe",
        )?;
        // Drop must abort input even if a later setup step fails.
        self.configured = true;
        Ok(())
    }
}

impl Drop for Device<'_> {
    fn drop(&mut self) {
        if self.configured {
            let _ = self.abort(INPUT);
        }
        // SAFETY: This Device owns exactly one successful FT_Create. All transfers have
        // completed, including aborted initialization reads. Its borrowed Api outlives this close.
        unsafe { self.api.handles.close(self.handle) };
    }
}

fn check_stop(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err(Error::Stopped)
    } else {
        Ok(())
    }
}

fn finish_write(
    code: Status,
    written: u32,
    expected: usize,
    abort: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let result = status(code, platform::WRITE).and({
        if written as usize == expected {
            Ok(())
        } else {
            Err(Error::InvalidResponse)
        }
    });
    // A failed abort must not hide the original command failure.
    result.inspect_err(|_| {
        let _ = abort();
    })
}

impl StringDescriptor {
    fn matches(&self, expected: &str) -> bool {
        if self.kind != 3 || self.length < 2 || !self.length.is_multiple_of(2) {
            return false;
        }
        // USB bLength includes the two-byte header. Do not accept prefixes or embedded NULs.
        let name = &self.text[..usize::from(self.length - 2) / 2];
        PRODUCTS.contains(&expected) && name.iter().copied().eq(expected.encode_utf16())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::board;

    #[test]
    fn target_checks_the_serial_before_product_and_preserves_anonymous_selection() {
        let target = board(c"A");
        let mut other = board(c"A");
        other.product = "N3DSXL.2";
        assert!(matches!(
            check_target(&target, &[board(c"A"), other], false),
            Err(Error::Disconnected)
        ));
        let mut moved = board(c"A");
        moved.index += 1;
        check_target(&target, &[moved, board(c"B")], false).unwrap();
        let mut anonymous = board(c"");
        anonymous.index += 1;
        check_target(&board(c""), &[anonymous, board(c"")], true).unwrap();
    }

    #[test]
    fn write_failure_aborts_once_and_keeps_the_command_error() {
        let mut aborted = false;
        let result = finish_write(32, 0, 4, || {
            aborted = true;
            Err(Error::Disconnected)
        });
        assert!(aborted);
        assert!(matches!(
            result,
            Err(Error::D3xx {
                function: platform::WRITE,
                code: 32
            })
        ));
        assert!(matches!(
            finish_write(0, 2, 4, || Ok(())),
            Err(Error::InvalidResponse)
        ));
        assert!(finish_write(0, 4, 4, || panic!("unexpected abort")).is_ok());
    }

    #[test]
    fn distinguish_timeout_disconnect_and_ambiguous_io_errors() {
        for code in [2, 30] {
            assert!(matches!(status(code, "read"), Err(Error::Disconnected)));
        }
        assert!(matches!(status(19, "read"), Err(Error::Timeout("read"))));
        for code in [4, 32] {
            assert!(
                matches!(status(code,"read"), Err(Error::D3xx{code:c,function:"read"}) if c==code)
            );
        }
    }

    #[test]
    fn descriptor_requires_an_exact_product_string() {
        for (name, expected) in [
            ("N3DSXL", true),
            ("N3DSXL.2", true),
            ("N3DSXL.3", false),
            ("N3DSXL\0other", false),
        ] {
            let mut product = StringDescriptor {
                kind: 3,
                length: (2 + name.len() * 2) as u8,
                text: [0; 256],
            };
            for (target, unit) in product.text.iter_mut().zip(name.encode_utf16()) {
                *target = unit;
            }
            assert_eq!(product.matches(name), expected);
            assert!(!product.matches("different"));
            product.length -= 1;
            assert!(!product.matches(name));
        }
    }

    #[test]
    fn descriptor_layouts_match_the_sdk() {
        use std::mem::offset_of;
        assert_eq!(
            (
                size_of::<DeviceDescriptor>(),
                align_of::<DeviceDescriptor>()
            ),
            (18, 2)
        );
        assert_eq!(offset_of!(DeviceDescriptor, vendor), 8);
        assert_eq!(offset_of!(DeviceDescriptor, product), 10);
        assert_eq!(offset_of!(DeviceDescriptor, product_index), 15);
        assert_eq!(
            (
                size_of::<StringDescriptor>(),
                align_of::<StringDescriptor>()
            ),
            (514, 2)
        );
        assert_eq!(offset_of!(StringDescriptor, text), 2);
    }
}
