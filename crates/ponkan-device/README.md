# ponkan-device

Capture both screens and stereo PCM directly from a Loopy new 3DS XL board on Windows 11 x64. The supported USB product strings are `N3DSXL` and `N3DSXL.2`.

Install the [FTDI D3XX x64 driver](https://ftdichip.com/drivers/d3xx-drivers/) version 1.3.0.10 or later. Check the driver version in Device Manager. Updating only the DLL can leave an older driver that hangs during initialization. Place a trusted x64 `FTD3XX.dll` beside the executable or in System32. Neither the driver nor the DLL is bundled.

```rust
use ponkan_device::{enumerate, Error};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let boards = enumerate()?;
    let mut device = boards.first().ok_or("no available board")?.connect()?;
    for _ in 0..4 {
        match device.read() {
            Ok(frame) => {
                println!("{} RGB bytes, {} RGB bytes, {} stereo pairs",
                    frame.video.top().len(), frame.video.bottom().len(), frame.pcm.len());
                return Ok(());
            }
            Err(Error::Packet(e)) => eprintln!("{e}"),
            Err(e) => return Err(e.into()),
        }
    }
    Err("no complete frame".into())
}
```

A frame borrows the device's reusable buffers. Its timestamp is sampled after the USB read and before decoding, in 100 ns units of the host performance counter. Use `clock_100ns()` to correlate other events on the same machine. The application decides how to handle short transfers, timeouts and reconnection.

[Full example](https://github.com/niart120/ponkan-driver/blob/main/crates/ponkan-device/examples/capture.rs) · [MIT license](https://github.com/niart120/ponkan-driver/blob/main/LICENSE)
