# ponkan-core

Decode 2D USB transfers from Loopy new 3DS XL capture boards. This `no_std` crate uses `alloc` and has no OS or USB dependencies. For live capture on Windows x64, use [ponkan-device](https://github.com/niart120/ponkan-driver/tree/main/crates/ponkan-device).

Pass only the bytes received in one transfer. The decoded images are packed RGB8, starting at the top left. Audio is an iterator of signed 16-bit stereo pairs in left/right order.

```rust
use ponkan_core::{protocol::{Packet, VIDEO_BYTES}, video::Layout};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let transfer = vec![0; VIDEO_BYTES + 4];
    let packet = Packet::parse(&transfer)?;
    let mut top = Layout::Top.black_frame();
    let mut bottom = Layout::Bottom.black_frame();
    packet.decode_video(&mut top, &mut bottom)?;
    assert_eq!(packet.audio().next(), Some([0, 0]));
    Ok(())
}
```

[Transfer format](https://github.com/niart120/ponkan-driver/blob/main/docs/capture.md) · [MIT license](https://github.com/niart120/ponkan-driver/blob/main/LICENSE)
