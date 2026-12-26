use ponkan_device::enumerate;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let devices = enumerate()?;
    for (i, info) in devices.iter().enumerate() {
        println!("{i}: {} {:?}", info.product(), info.serial());
    }
    let index = std::env::args()
        .nth(1)
        .map(|s| s.parse::<usize>())
        .transpose()?
        .unwrap_or(0);
    let mut device = devices.get(index).ok_or("device unavailable")?.connect()?;
    let mut attempts = 0;
    let frame = loop {
        match device.read() {
            Ok(frame) => break frame,
            Err(ponkan_device::Error::Packet(e)) if attempts < 3 => {
                eprintln!("{e}");
                attempts += 1;
            }
            Err(e) => return Err(e.into()),
        }
    };
    println!(
        "{} × 100 ns: top {} bytes, bottom {} bytes, {} stereo pairs",
        frame.captured_at_100ns,
        frame.video.top().len(),
        frame.video.bottom().len(),
        frame.pcm.len()
    );
    device.disconnect();
    Ok(())
}
