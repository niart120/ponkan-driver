# ponkan-device

Capture 2D video from both screens and stereo PCM directly from a Loopy new 3DS XL board (`N3DSXL` / `N3DSXL.2`) on Windows 11 or Linux. The application handles reconnection after capture starts, frame pacing, gap filling, resampling, and streaming.

**Windows WinUSB and Linux support are Experimental.** Capture, shutdown, and reconnection with a physical board remain untested on both x86_64 and Arm64 with these drivers. See the [changelog](https://github.com/niart120/ponkan-driver/blob/main/CHANGELOG.md) for test coverage by platform.

## Usage

```toml
[dependencies]
ponkan-device = "0.2"
```

```rust
use ponkan_device::{Error, enumerate};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let devices = enumerate()?;
    let mut device = devices.first().ok_or("no available board")?.connect()?;

    loop {
        match device.read() {
            Ok(frame) => {
                let top = frame.video.top();       // 400 x 240 RGB8
                let bottom = frame.video.bottom(); // 320 x 240 RGB8
                println!(
                    "{} (100ns): top {}B, bottom {}B, {} stereo pairs",
                    frame.captured_at_100ns,
                    top.len(),
                    bottom.len(),
                    frame.pcm.len(),
                );
                break;
            }
            Err(Error::Packet(_) | Error::WaitTimeout) => continue,
            Err(e) => return Err(e.into()),
        }
    }

    device.disconnect();
    Ok(())
}
```

Before the first valid transfer, the capture worker discards up to two fragments of 1–518,399 bytes per connection. This does not restart the one-second wait in `read()`.

A `Frame` references internal buffers owned by `Device` until the next `read()`. Copy any data you need to keep. `Error::Packet` and `Error::WaitTimeout` keep the connection open for subsequent reads, while other errors stop the capture worker and require reconnecting. Use `DeviceInfo::serial()` to target a specific board and `clock_100ns()` to correlate timestamps on the same host.

## Connection handling

Windows and Linux support one active board per process. Use `discover()` to look for another board while capturing. It reads the OS USB inventory without loading D3XX. Candidates can include boards already in use. An empty list means no candidates were found. If the OS inventory is inaccessible, the call returns `Error::Discovery`.

To switch boards, disconnect the current device and call `enumerate()`. Pass the complete result to `selected.find_in(&devices)`, where `selected` is a `DiscoveredDevice`. This returns a matching `DeviceInfo` reference only when the serial is unique in both lists and the product and USB IDs agree. You can select a board without a serial directly from the new enumeration. If several devices share a serial, unplug the others and enumerate again. If D3XX reports a duplicate serial during the final check, `connect()` returns `Error::Disconnected` without opening a device.

While the same instance of `ponkan-device` is enumerating, connecting, capturing, or cleaning up, another call to `enumerate()` or `connect()` immediately returns `Error::Busy`, even for a different board. If the selected board is missing when `connect()` checks it again, the call returns `Error::Disconnected`.

Initialization drains residual video before reading configuration data. During firmware selection, the worker sends read-only USB `GET_STATUS` requests through `FT_ControlTransfer`. A failed request or a response other than two bytes ends the initialization attempt.

On Windows, if initialization fails with `FT_WritePipe` status 32 or `FT_Create` status 3, `connect()` retries once only if a uniquely identified board disappears and reappears. The retry must start within two seconds of cleanup. A failed retry preserves the original error. On Linux, initialization stops at the first failure.

`connect()` waits up to four seconds for the USB worker to report readiness after it starts. After `Error::Timeout("connect")`, both enumeration and connection attempts return `Error::Busy` until cleanup finishes. If the driver never returns, restarting the application may be necessary.

## Runtime requirements

D3XX is loaded at runtime. You can build without it. Close other applications using the board and power on the 3DS before capturing.

### Windows 11 x64 (WDF)

- Install the [FTDI D3XX x64 WDF driver](https://ftdichip.com/drivers/d3xx-drivers/) version 1.3.0.10 or later (check the version in Device Manager).
- Place an x64 `FTD3XX.dll` beside the executable or in Windows System32. The DLL must support overlapped reads and `FT_ControlTransfer`.

### Windows 11 x64 and Arm64 with WinUSB (Experimental)

Use the [FTDI WinUSB D3XX 1.4.0.6 package](https://ftdichip.com/drivers/d3xx-drivers/). For Arm64, target `aarch64-pc-windows-msvc`.

1. Install the WinUSB driver from `WU_FTD3XX_Driver` for the board.
2. Place `FTD3XXWU.dll` beside the executable. Choose the `x64` or `ARM64` folder under `WU_FTD3XXLib/Dynamic` to match the application.

On x64, placing both DLLs beside the executable selects WDF. If neither is present, the application looks for the WDF DLL in System32. Arm64 always uses WinUSB.

### Linux with glibc (Experimental)

Install [FTDI D3XX 1.1.8](https://ftdichip.com/drivers/d3xx-drivers/) for the application target (Linux x64 for x86_64, ARM v8 for Arm64 including 64-bit Raspberry Pi OS). Make `libftd3xx.so` available in a trusted library search path. Grant your user read and write access to the USB device using the supplied `51-ftd3xx.rules` as a reference.

If a D3XX read never completes, `disconnect()` and dropping the device can block indefinitely. Compare `clock_100ns()` values only within the same Linux boot and time namespace. Windows host timestamps use a different clock from WSL2.

[Transfer format and design](https://github.com/niart120/ponkan-driver/blob/main/docs/capture.md) · [Full example](https://github.com/niart120/ponkan-driver/blob/main/crates/ponkan-device/examples/capture.rs) · [MIT license](https://github.com/niart120/ponkan-driver/blob/main/LICENSE)
