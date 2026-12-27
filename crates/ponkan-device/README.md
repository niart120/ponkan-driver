# ponkan-device

Capture 2D video from both screens and stereo PCM directly from a Loopy new 3DS XL board (`N3DSXL` / `N3DSXL.2`) on Windows 11 x64. Reconnection after capture starts, frame pacing, gap filling, resampling, and streaming are left to the application.

## Usage

```toml
[dependencies]
ponkan-device = "0.1.1"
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

## Connection handling in 0.1.1

The public API is unchanged. Initialization now drains residual video before reading configuration data. During firmware selection, the worker sends read-only USB `GET_STATUS` requests through `FT_ControlTransfer`. A failed request or a response other than two bytes ends the initialization attempt.

If initialization fails with `FT_WritePipe` status 32 or `FT_Create` status 3, `connect()` retries once only if a uniquely identified board disappears and reappears. The retry must start within two seconds of cleanup. A failed retry preserves the original error.

`connect()` waits up to four seconds for the USB worker to report readiness after it starts. After `Error::Timeout("connect")`, cleanup may still be in progress. Connecting to the same device returns `Error::Disconnected` until the worker finishes. If the driver never returns, restarting the application may be necessary.

## Runtime requirements

The D3XX driver and DLL are loaded dynamically at runtime and are not required to build (neither is bundled):

- Install the [FTDI D3XX x64 driver](https://ftdichip.com/drivers/d3xx-drivers/) version 1.3.0.10 or later (check the version in Device Manager).
- Place an x64 `FTD3XX.dll` beside the executable or in Windows System32. The DLL must support overlapped reads and `FT_ControlTransfer`. Version 1.3.0.10 was tested with an N3DSXL.2.
- Close other applications using the board and power on the 3DS before capturing.

[Transfer format and design](https://github.com/niart120/ponkan-driver/blob/main/docs/capture.md) · [Full example](https://github.com/niart120/ponkan-driver/blob/main/crates/ponkan-device/examples/capture.rs) · [MIT license](https://github.com/niart120/ponkan-driver/blob/main/LICENSE)
