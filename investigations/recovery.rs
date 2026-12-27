//! Windows 11 の英語表示の pnputil と FT600 一台で使う。
//! --internal では connect 内部の復旧だけを検証し、呼び出し側から再試行しない。
use ponkan_device::{Device, DeviceInfo, Error, clock_100ns, enumerate};
use std::{
    process::Command,
    sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    thread,
    time::Duration,
};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn now() -> u64 {
    clock_100ns() / 10
}

fn pnp(args: &[&str]) -> Result<String> {
    let output = Command::new("pnputil.exe")
        .args(["/enum-devices", "/connected"])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err("pnputil failed".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn started() -> Result<bool> {
    let t = now();
    let state = pnp(&["/deviceid", r"USB\VID_0403&PID_601E&MI_00", "/properties"])?;
    let end = now();
    let ready = state
        .lines()
        .filter_map(|s| s.strip_prefix("Status:"))
        .map(str::trim)
        .eq(["Started"]);
    let arrival = state
        .lines()
        .skip_while(|s| !s.contains("LastArrivalDate"))
        .nth(1)
        .unwrap_or("")
        .trim();
    println!("{t} pnp end={end} ready={ready} arrival={arrival}");
    let problems = pnp(&["/problem", "43"])?;
    if !problems.contains("No devices were found") {
        eprintln!("{} {problems}", now());
        return Err("check code 43".into());
    }
    Ok(ready)
}

fn sample(mut device: Device) -> Result<()> {
    let t = now();
    let (mut frames, mut pairs, mut prev) = (0, 0, 0);
    let mut peaks = [0u16; 2];
    let mut visible = [false; 2];
    while frames < 6 || pairs < 3072 {
        if now() - t > 5_000_000 {
            return Err("media timeout".into());
        }
        match device.read() {
            Ok(f) => {
                if frames == 0 {
                    println!("{} first", f.captured_at_100ns / 10)
                }
                assert!(f.captured_at_100ns >= prev);
                prev = f.captured_at_100ns;
                for (seen, screen) in visible.iter_mut().zip([f.video.top(), f.video.bottom()]) {
                    *seen |= screen.iter().any(|b| *b != 0);
                }
                for pair in f.pcm {
                    for i in 0..2 {
                        peaks[i] = peaks[i].max(pair[i].unsigned_abs())
                    }
                }
                pairs += f.pcm.len();
                frames += 1;
            }
            Err(Error::Packet(_) | Error::WaitTimeout) => continue,
            Err(e) => return Err(e.into()),
        }
    }
    println!("{} media {frames} {pairs} {visible:?} {peaks:?}", now());
    device.disconnect();
    println!("{} released", now());
    Ok(())
}

fn recover(
    info: &DeviceInfo,
    failed: u64,
    missing: &AtomicBool,
    ready: &AtomicBool,
    stop: &AtomicBool,
) -> Result<()> {
    while now() - failed < 5_000_000 && !stop.load(SeqCst) {
        let t = now();
        let found = enumerate().map(|v| {
            v.iter()
                .filter(|d| d.serial() == info.serial() && d.product() == info.product())
                .count()
        });
        println!("{t} list end={} matches={found:?}", now());
        if matches!(found, Ok(1))
            && missing.load(SeqCst)
            && ready.load(SeqCst)
            && started()?
            && !stop.load(SeqCst)
        {
            println!("{} retry", now());
            let device = info.connect()?;
            println!("{} recovered", now());
            return sample(device);
        }
        thread::sleep(Duration::from_millis(50));
    }
    Err("no confirmed recovery".into())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let (serial, count, gap, internal) = match args.as_slice() {
        [serial, count, gap] => (serial, count, gap, false),
        [serial, count, gap, flag] if flag == "--internal" => (serial, count, gap, true),
        _ => return Err("SERIAL COUNT GAP_MS [--internal]".into()),
    };
    let count = count.parse::<usize>()?;
    let gap = Duration::from_millis(gap.parse()?);
    if serial.is_empty() || count == 0 || !started()? {
        return Err("not ready".into());
    }
    println!("pid={}", std::process::id());
    let (missing, ready, stop) = (
        AtomicBool::new(false),
        AtomicBool::new(true),
        AtomicBool::new(false),
    );
    let progress = AtomicU64::new(now());
    thread::scope(|scope| {
        let monitor = scope.spawn(|| {
            while !stop.load(SeqCst) {
                // Only this standalone measurement process may exit on a stuck driver call.
                if now().saturating_sub(progress.load(SeqCst)) > 15_000_000 {
                    eprintln!("{} watchdog: no completed cycle for 15 s", now());
                    std::process::exit(2);
                }
                match started() {
                    Ok(active) => {
                        ready.store(active, SeqCst);
                        if !active {
                            missing.store(true, SeqCst)
                        }
                    }
                    Err(e) => {
                        stop.store(true, SeqCst);
                        return Err(e.to_string());
                    }
                }
                thread::sleep(Duration::from_millis(20));
            }
            Ok(())
        });
        let result = (|| {
            for i in 1..=count {
                if i > 1 {
                    thread::sleep(gap)
                }
                progress.store(now(), SeqCst);
                if missing.load(SeqCst) || stop.load(SeqCst) {
                    return Err("stop".into());
                }
                let list = enumerate()?;
                let mut candidates = list
                    .iter()
                    .filter(|d| d.serial().to_bytes() == serial.as_bytes());
                let info = candidates.next().ok_or("not found")?;
                if candidates.next().is_some() || missing.load(SeqCst) || stop.load(SeqCst) {
                    return Err("stop".into());
                }
                println!("{} connect {i}", now());
                match info.connect() {
                    Ok(device) => {
                        println!("{} connected", now());
                        sample(device)?;
                        if missing.load(SeqCst) {
                            if internal {
                                println!("{} stop after PnP change", now());
                                return Ok(());
                            }
                            return Err("lost during session".into());
                        }
                    }
                    Err(e) => {
                        let failed = now();
                        println!("{failed} failed {e}");
                        if internal {
                            return Err(e.into());
                        }
                        return match e {
                            Error::D3xx {
                                function: "FT_WritePipe" | "D3XX bulk read",
                                code: 32,
                            }
                            | Error::D3xx {
                                function: "FT_Create",
                                code: 3,
                            } => recover(info, failed, &missing, &ready, &stop),
                            _ => Err(e.into()),
                        };
                    }
                }
            }
            Ok(())
        })();
        // Windows can report descriptor failure after connect has already returned.
        // Continue passive PnP observation only, with no D3XX calls.
        if internal && result.is_err() {
            let end = now() + 5_000_000;
            while now() < end && !stop.load(SeqCst) {
                thread::sleep(Duration::from_millis(50));
            }
        }
        stop.store(true, SeqCst);
        monitor.join().expect("monitor")?;
        result
    })
}
