//! FTD3XX.dll の同期 API。ハンドルの所有者と USB の呼び出しは一つの取得スレッドに限る。

use std::{ffi::c_void, ptr, time::Duration};

use crate::{DeviceInfo, Error, Result};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_APPLICATION_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use ponkan_core::protocol::TRANSFER_BYTES;

const PRODUCTS: [&str; 2] = ["N3DSXL", "N3DSXL.2"];

const VID: u16 = 0x0403;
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

type PipeIo = unsafe extern "system" fn(Handle, u8, *mut u8, u32, *mut u32, *mut c_void) -> Status;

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
    open: unsafe extern "system" fn(*mut c_void, u32, *mut Handle) -> Status,
    close: unsafe extern "system" fn(Handle) -> Status,
    descriptor: unsafe extern "system" fn(Handle, *mut DeviceDescriptor) -> Status,
    string: unsafe extern "system" fn(Handle, u8, *mut StringDescriptor) -> Status,
    timeout: unsafe extern "system" fn(Handle, u8, u32) -> Status,
    abort: unsafe extern "system" fn(Handle, u8) -> Status,
    stream: unsafe extern "system" fn(Handle, i32, i32, u8, u32) -> Status,
    read: PipeIo,
    read_ex: PipeIo,
    write: PipeIo,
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

impl Api {
    pub(super) fn load() -> Result<Self> {
        // SAFETY: Use only the installed x64 vendor DLL in System32 or the packaged EXE directory.
        let dll = unsafe {
            Library::load_with_flags(
                "FTD3XX.dll",
                LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(Error::Library)?;
        // SAFETY: The names, WINAPI signatures and repr(C) layouts match the Windows ftd3xx.h.
        // All function pointers are private and Api retains the module until every Device is closed.
        unsafe {
            Ok(Self {
                count: *dll
                    .get(b"FT_CreateDeviceInfoList\0")
                    .map_err(Error::Library)?,
                detail: *dll
                    .get(b"FT_GetDeviceInfoDetail\0")
                    .map_err(Error::Library)?,
                open: *dll.get(b"FT_Create\0").map_err(Error::Library)?,
                close: *dll.get(b"FT_Close\0").map_err(Error::Library)?,
                descriptor: *dll
                    .get(b"FT_GetDeviceDescriptor\0")
                    .map_err(Error::Library)?,
                string: *dll
                    .get(b"FT_GetStringDescriptor\0")
                    .map_err(Error::Library)?,
                timeout: *dll.get(b"FT_SetPipeTimeout\0").map_err(Error::Library)?,
                abort: *dll.get(b"FT_AbortPipe\0").map_err(Error::Library)?,
                stream: *dll.get(b"FT_SetStreamPipe\0").map_err(Error::Library)?,
                read: *dll.get(b"FT_ReadPipe\0").map_err(Error::Library)?,
                read_ex: *dll.get(b"FT_ReadPipeEx\0").map_err(Error::Library)?,
                write: *dll.get(b"FT_WritePipe\0").map_err(Error::Library)?,
                _library: dll,
            })
        }
    }

    pub(super) fn list(&self) -> Result<Vec<DeviceInfo>> {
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
            // and description buffers exceed the SDK's 24 and 32 byte fields. No handle from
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
            let name = description.split(|c| *c == 0).next().unwrap_or_default();
            if flags & 1 == 0
                && id >> 16 == u32::from(VID)
                && let Some(product) = PRODUCTS.into_iter().find(|p| p.as_bytes() == name)
            {
                let serial = std::ffi::CStr::from_bytes_until_nul(&serial)
                    .map_err(|_| Error::InvalidResponse)?
                    .to_owned();
                found.push(DeviceInfo {
                    index,
                    serial,
                    id,
                    location,
                    product,
                });
            }
        }
        Ok(found)
    }

    fn open_checked(&self, candidate: &DeviceInfo) -> Result<Device<'_>> {
        let (id, flag) = if !candidate.serial.is_empty() {
            (candidate.serial.as_ptr().cast_mut().cast(), 1)
        } else {
            (candidate.index as usize as *mut c_void, 0x10)
        };
        let mut handle = ptr::null_mut();
        // SAFETY: FT_Create accepts a NUL-terminated serial or an index encoded in the pointer
        // value according to flag. The serial and output pointer live through the call.
        status(unsafe { (self.open)(id, flag, &mut handle) }, "FT_Create")?;
        if handle.is_null() {
            return Err(Error::InvalidResponse);
        }
        let device = Device {
            api: self,
            handle,
            configured: false,
        };
        device.verify_product(candidate)?;
        Ok(device)
    }

    pub(super) fn connect(&self, candidate: &DeviceInfo) -> Result<Device<'_>> {
        if !self.list()?.iter().any(|item| item.matches(candidate)) {
            return Err(Error::Disconnected);
        }
        let mut device = self.open_checked(candidate)?;
        device.timeout(INPUT, 200)?;
        device.timeout(OUTPUT, 200)?;
        device.write(SPI_ON)?;
        let start = std::time::Instant::now();
        let drain = device.read_with(self.read, &mut vec![0; 0x100000]);
        finish_drain(drain, || device.abort(INPUT))?;
        std::thread::sleep(CONFIG_WAIT.saturating_sub(start.elapsed()));
        device.write(SPI_ON)?;
        device.write(&[0x80, 0x01, 0xab, 0x00])?;
        device.write(&[0x90, 0x08, 0x03, 0x02, 0, 0, 0, 0])?;
        let mut config = [0; 16];
        if device.read_config(&mut config)? == 0 {
            return Err(Error::InvalidResponse);
        }
        device.write(&[0x80, 0x01, 0xab, 0])?;
        device.write(SPI_OFF)?;

        device.write(SPI_ON)?;
        device.write(&[0x43, 0, 0, 0])?;
        std::thread::sleep(CONFIG_WAIT);
        device.write(SPI_OFF)?;
        device.write(SPI_ON)?;
        device.write(&[0x98, 0x05, 0x9f, 0])?;
        let length = device.read_config(&mut config)?;
        device.write(SPI_OFF)?;
        if length < 4 {
            return Err(Error::InvalidResponse);
        }
        if config[3] == 0xc1 {
            // On 3D-capable boards, firmware slot 0 selects the two-screen layout.
            // cc3dsfs reasserts SPI access after the switch to enable game audio.
            device.write(SPI_ON)?;
            device.write(&[0x42, 0, 0, 0])?;
            std::thread::sleep(CONFIG_WAIT);
            device.write(SPI_ON)?;
            device.write(SPI_OFF)?;
        }

        device.set_stream()?;
        device.configured = true;
        device.abort(INPUT)?;
        device.set_stream()?;
        device.timeout(INPUT, 200)?;
        Ok(device)
    }
}

pub(super) struct Device<'a> {
    api: &'a Api,
    handle: Handle,
    configured: bool,
}

impl Device<'_> {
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

    fn timeout(&self, pipe: u8, millis: u32) -> Result<()> {
        // SAFETY: handle is live, pipe is a fixed endpoint, timeout is nonzero.
        status(
            unsafe { (self.api.timeout)(self.handle, pipe, millis) },
            "FT_SetPipeTimeout",
        )
    }

    fn abort(&self, pipe: u8) -> Result<()> {
        // SAFETY: Only the owner thread accesses this live handle and its bulk endpoints.
        status(
            unsafe { (self.api.abort)(self.handle, pipe) },
            "FT_AbortPipe",
        )
    }

    fn set_stream(&self) -> Result<()> {
        // SAFETY: handle is live, only INPUT is selected, and size is the 2D transfer length.
        status(
            unsafe { (self.api.stream)(self.handle, 0, 0, INPUT, TRANSFER_BYTES as u32) },
            "FT_SetStreamPipe",
        )
    }

    fn write(&self, data: &[u8]) -> Result<()> {
        let mut written = 0;
        // SAFETY: FT_WritePipe only reads its input. Null OVERLAPPED selects a synchronous
        // transfer; data and written stay valid for the entire call. Commands fit in ULONG.
        let result = unsafe {
            (self.api.write)(
                self.handle,
                OUTPUT,
                data.as_ptr().cast_mut(),
                data.len() as u32,
                &mut written,
                ptr::null_mut(),
            )
        };
        finish_write(result, written, data.len(), || self.abort(OUTPUT))
    }

    fn read_config(&self, config: &mut [u8]) -> Result<usize> {
        self.read_with(self.api.read, config).inspect_err(|_| {
            let _ = self.abort(INPUT);
        })
    }

    fn read_with(&self, read: PipeIo, buffer: &mut [u8]) -> Result<usize> {
        let mut received = 0;
        let length = u32::try_from(buffer.len()).map_err(|_| Error::InvalidResponse)?;
        // SAFETY: This synchronous call can write at most length bytes into the exclusive
        // buffer. Its output DWORD and buffer both outlive the call.
        let code = unsafe {
            read(
                self.handle,
                INPUT,
                buffer.as_mut_ptr(),
                length,
                &mut received,
                ptr::null_mut(),
            )
        };
        status(code, "D3XX bulk read")?;
        if received > length {
            return Err(Error::InvalidResponse);
        }
        Ok(received as usize)
    }

    pub(super) fn read_transfer(&self, buffer: &mut [u8]) -> Result<usize> {
        self.read_with(self.api.read_ex, buffer)
    }
}

impl Drop for Device<'_> {
    fn drop(&mut self) {
        if self.configured {
            let _ = self.abort(INPUT);
        }
        // SAFETY: This Device owns exactly one successful FT_Create. All pipe calls were
        // synchronous and have returned. Its borrowed Api outlives this close.
        unsafe { (self.api.close)(self.handle) };
    }
}

fn finish_drain(read: Result<usize>, abort: impl FnOnce() -> Result<()>) -> Result<()> {
    match read {
        Ok(_) => Ok(()),
        // The old stream can be empty. Reuse the handle only if abort succeeds.
        Err(Error::Timeout(_)) => abort(),
        Err(e) => {
            let _ = abort();
            Err(e)
        }
    }
}

fn finish_write(
    code: Status,
    written: u32,
    expected: usize,
    abort: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let result = status(code, "FT_WritePipe").and({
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
                function: "FT_WritePipe",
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
    fn drain_can_continue_only_after_success_or_recovered_timeout() {
        assert!(finish_drain(Ok(8), || panic!("unexpected abort")).is_ok());
        assert!(finish_drain(Err(Error::Timeout("read")), || Ok(())).is_ok());
        assert!(matches!(
            finish_drain(Err(Error::Timeout("read")), || Err(Error::Disconnected)),
            Err(Error::Disconnected)
        ));
        let mut aborted = false;
        let result = finish_drain(Err(Error::Disconnected), || {
            aborted = true;
            Err(Error::Timeout("abort"))
        });
        assert!(aborted);
        assert!(matches!(result, Err(Error::Disconnected)));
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
    fn descriptor_layouts_match_the_x64_sdk() {
        assert_eq!(size_of::<DeviceDescriptor>(), 18);
        assert_eq!(size_of::<StringDescriptor>(), 514);
    }
}
