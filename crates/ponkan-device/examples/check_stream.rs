use ponkan_device::{Error, enumerate};
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let n = std::env::args()
        .nth(1)
        .unwrap_or("300".into())
        .parse::<usize>()?;
    let devices = enumerate()?;
    let info = devices.first().ok_or("no device")?;
    println!("{} {:?}", info.product(), info.serial());
    for count in [n, 60] {
        let mut device = info.connect()?;
        let start = Instant::now();
        let mut prev = 0;
        let mut pairs = 0;
        let mut peaks = [0u16; 2];
        let mut pixels = [0usize; 2];
        let mut bad = 0;
        let mut valid = 0;
        for _ in 0..count {
            match device.read() {
                Ok(frame) => {
                    assert!(frame.captured_at_100ns >= prev);
                    prev = frame.captured_at_100ns;
                    valid += 1;
                    for (seen, screen) in pixels
                        .iter_mut()
                        .zip([frame.video.top(), frame.video.bottom()])
                    {
                        *seen += usize::from(screen.iter().any(|b| *b != 0));
                    }
                    pairs += frame.pcm.len();
                    for pair in frame.pcm {
                        for i in 0..2 {
                            peaks[i] = peaks[i].max(pair[i].unsigned_abs());
                        }
                    }
                }
                Err(Error::Packet(e)) => {
                    bad += 1;
                    if bad < 5 {
                        println!("invalid at {valid}: {e}");
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        println!(
            "{:?}: valid={valid} invalid={bad} nonblack={pixels:?} pairs={pairs} peak={peaks:?}",
            start.elapsed()
        );
        device.disconnect();
    }
    Ok(())
}
