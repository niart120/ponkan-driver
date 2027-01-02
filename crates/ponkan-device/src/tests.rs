use super::*;
use std::sync::{Barrier, Mutex};

// Only tests that exercise the process-wide reservation need to run in sequence.
pub(super) static RESERVATION_TESTS: Mutex<()> = Mutex::new(());

pub(super) fn board(serial: &CStr) -> DeviceInfo {
    DeviceInfo {
        index: 1,
        location: 2,
        id: 0x0403601e,
        product: "N3DSXL",
        serial: serial.into(),
    }
}

fn assert_busy() {
    let before = d3xx::LOAD_ATTEMPTS.load(Ordering::Relaxed);
    assert!(matches!(enumerate(), Err(Error::Busy)));
    for serial in [c"board", c"other"] {
        assert!(matches!(board(serial).connect(), Err(Error::Busy)));
    }
    assert_eq!(d3xx::LOAD_ATTEMPTS.load(Ordering::Relaxed), before);
}

#[test]
fn simultaneous_reservations_have_one_winner() {
    let _serial = RESERVATION_TESTS.lock().unwrap();
    let barrier = Barrier::new(2);
    let results = thread::scope(|scope| {
        let attempt = || {
            barrier.wait();
            Reservation::acquire()
        };
        let other = scope.spawn(attempt);
        [attempt(), other.join().unwrap()]
    });
    assert!(matches!(
        results,
        [Ok(_), Err(Error::Busy)] | [Err(Error::Busy), Ok(_)]
    ));
    assert_busy();
    drop(results);
    assert!(Reservation::acquire().is_ok());
}

#[test]
fn startup_failure_reaches_caller() {
    let _serial = RESERVATION_TESTS.lock().unwrap();
    let result = board(c"board").connect_with(CONNECT_TIMEOUT, |selected, _| {
        assert_eq!(selected.serial(), c"board");
        assert_busy();
        Err(Error::Disconnected)
    });
    assert!(matches!(result, Err(Error::Disconnected)));
    assert!(Reservation::acquire().is_ok());
}

#[test]
fn short_read_then_valid_transfers_then_disconnect() -> Result<()> {
    for mark in [11u8, 22] {
        let before = clock_100ns();
        let mut device = Device::spawn_worker(CONNECT_TIMEOUT, move |pipe| {
            let mut n: usize = 0;
            let mut buffers = [0; 2];
            pipe.receive(|data| {
                let i = n.saturating_sub(1) % 2;
                if n == 0 || n == 2 {
                    buffers[i] = data.as_ptr() as usize;
                } else {
                    assert_eq!(buffers[i], data.as_ptr() as usize);
                }
                if n >= 2 {
                    assert_ne!(buffers[0], buffers[1]);
                }
                n += 1;
                match n {
                    1 => Ok(2),
                    2..=5 => {
                        data[..VIDEO_BYTES].fill(mark);
                        data[VIDEO_BYTES..VIDEO_BYTES + 4].copy_from_slice(&[mark, 0, 255, 255]);
                        Ok(if n == 5 { VIDEO_BYTES } else { VIDEO_BYTES + 4 })
                    }
                    _ => Err(Error::Disconnected),
                }
            })
        })?;
        let mut prev = before;
        let mut ptrs = None;
        for i in 0..4 {
            let frame = device.read()?;
            assert!((prev..=clock_100ns()).contains(&frame.captured_at_100ns));
            prev = frame.captured_at_100ns;
            assert!(
                frame
                    .video
                    .top()
                    .iter()
                    .chain(frame.video.bottom())
                    .all(|v| *v == mark)
            );
            if i == 3 {
                assert!(frame.pcm.is_empty());
            } else {
                assert_eq!(frame.pcm, [[mark as i16, -1]]);
            }
            let current = (
                frame.video.top().as_ptr(),
                frame.video.bottom().as_ptr(),
                frame.pcm.as_ptr(),
            );
            assert_eq!(*ptrs.get_or_insert(current), current);
        }
        assert!(matches!(device.read(), Err(Error::Disconnected)));
        assert!(matches!(device.read(), Err(Error::Stopped)));
    }
    Ok(())
}

fn scripted(lengths: &'static [usize]) -> Result<Device> {
    Device::spawn_worker(CONNECT_TIMEOUT, move |pipe| {
        let mut lengths = lengths.iter().copied();
        pipe.receive(|_| lengths.next().ok_or(Error::Disconnected))
    })
}

#[test]
fn two_fragments_then_video_reach_the_first_read() -> Result<()> {
    let mut device = scripted(&[2, VIDEO_BYTES - 1, VIDEO_BYTES])?;
    assert!(device.read()?.pcm.is_empty());
    assert!(matches!(device.read(), Err(Error::Disconnected)));
    Ok(())
}

#[test]
fn only_two_initial_fragments_are_skipped() -> Result<()> {
    let mut device = scripted(&[1, VIDEO_BYTES - 1, 3, 4, VIDEO_BYTES, 5])?;
    for actual in [3, 4] {
        assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == actual));
    }
    assert!(device.read()?.pcm.is_empty());
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 5));
    Ok(())
}

#[test]
fn first_valid_transfer_ends_skipping_even_at_length_limits() -> Result<()> {
    for lengths in [&[VIDEO_BYTES, 1][..], &[2, MAX_VALID_BYTES, 1][..]] {
        let mut device = scripted(lengths)?;
        device.read()?;
        assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 1));
    }
    Ok(())
}

#[test]
fn empty_first_read_uses_the_same_fragment_budget_only_on_windows() -> Result<()> {
    let mut device = scripted(&[0, 0, 1, 2, VIDEO_BYTES, 0])?;
    #[cfg(target_os = "linux")]
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 0));
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 0));
    #[cfg(windows)]
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 2));
    device.read()?;
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 0));
    Ok(())
}

#[test]
fn other_errors_are_never_swallowed_or_given_a_new_budget() -> Result<()> {
    let mut device = scripted(&[1, 0, MAX_VALID_BYTES + 1, 2, 3])?;
    for actual in [0, MAX_VALID_BYTES + 1, 3] {
        assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == actual));
    }
    let mut device = scripted(&[1])?;
    assert!(matches!(device.read(), Err(Error::Disconnected)));
    assert!(matches!(device.read(), Err(Error::Stopped)));
    Ok(())
}

#[test]
fn stop_after_fragment_prevents_another_usb_read() -> Result<()> {
    let (tx, rx) = sync_channel(1);
    let device = Device::spawn_worker(CONNECT_TIMEOUT, move |pipe| {
        let stop = Arc::clone(&pipe.stop);
        let mut reads = 0;
        let result = pipe.receive(|_| {
            reads += 1;
            stop.store(true, Ordering::Release);
            Ok(1)
        });
        tx.send(reads).unwrap();
        result
    })?;
    assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap(), 1);
    drop(device);
    Ok(())
}

#[test]
fn timeout_is_terminal() -> Result<()> {
    let mut device = Device::spawn_worker(CONNECT_TIMEOUT, |pipe| {
        let mut reads = [Ok(2), Err(Error::Timeout("read"))].into_iter();
        pipe.receive(|_| reads.next().unwrap())
    })?;
    assert!(matches!(device.read(), Err(Error::Timeout("read"))));
    assert!(matches!(device.read(), Err(Error::Stopped)));
    Ok(())
}

#[test]
fn reader_can_stop_with_both_buffers_in_flight() -> Result<()> {
    let _serial = RESERVATION_TESTS.lock().unwrap();
    let (tx, rx) = sync_channel(2);
    let device = board(c"board").connect_with(CONNECT_TIMEOUT, move |_, pipe| {
        pipe.receive(|_| {
            tx.send(()).unwrap();
            Ok(VIDEO_BYTES)
        })
    })?;
    for _ in 0..2 {
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    }
    let before = d3xx::LOAD_ATTEMPTS.load(Ordering::Relaxed);
    // WSL can lack the USB sysfs tree. Discovery still must not use or release the reservation.
    assert!(matches!(discover(), Ok(_) | Err(Error::Discovery(_))));
    assert_eq!(d3xx::LOAD_ATTEMPTS.load(Ordering::Relaxed), before);
    assert_busy();
    device.disconnect();
    assert!(Reservation::acquire().is_ok());
    assert!(rx.recv().is_err());
    Ok(())
}

#[test]
fn serial_survives_renumbering_but_anonymous_selection_requires_location_and_index() {
    let info = |index, location, serial: &str| DeviceInfo {
        index,
        location,
        id: 0x0403601e,
        product: "N3DSXL",
        serial: CString::new(serial).unwrap(),
    };
    assert!(info(0, 1, "abc").matches(&info(1, 2, "abc")));
    assert!(!info(0, 1, "abc").matches(&info(0, 1, "def")));
    assert!(!info(0, 1, "").matches(&info(0, 2, "")));
    assert!(!info(0, 1, "").matches(&info(1, 1, "")));
}

#[test]
fn waiting_timeout_does_not_end_the_session() -> Result<()> {
    let _serial = RESERVATION_TESTS.lock().unwrap();
    let (tx, rx) = sync_channel(3);
    let mut device = board(c"board").connect_with(CONNECT_TIMEOUT, move |_, pipe| {
        let mut first = true;
        pipe.receive(|_| {
            if std::mem::take(&mut first) {
                return Ok(1);
            }
            rx.recv_timeout(Duration::from_secs(5))
                .map_err(|_| Error::Disconnected)
        })
    })?;
    assert!(matches!(device.read(), Err(Error::WaitTimeout)));
    assert_busy();
    tx.send(2).unwrap();
    tx.send(3).unwrap();
    tx.send(VIDEO_BYTES).unwrap();
    assert!(matches!(device.read(), Err(Error::Packet(e)) if e.actual == 3));
    assert_busy();
    assert!(device.read()?.pcm.is_empty());
    drop(tx);
    assert!(matches!(device.read(), Err(Error::Disconnected)));
    assert!(Reservation::acquire().is_ok());
    Ok(())
}

#[test]
fn startup_timeout_retains_reservation_until_cleanup_finishes() {
    let _serial = RESERVATION_TESTS.lock().unwrap();
    let (resume, blocked) = sync_channel(1);
    let (finished, done) = sync_channel(1);
    let start = board(c"board").connect_with(Duration::from_millis(50), move |_, pipe| {
        let stop = Arc::clone(&pipe.stop);
        drop(pipe);
        // Model a driver call blocking during destruction, after Pipe went away.
        let resumed = blocked.recv_timeout(Duration::from_secs(3)).is_ok();
        let _ = finished.send((resumed, stop.load(Ordering::Acquire)));
        Err(Error::Disconnected)
    });
    assert!(matches!(start, Err(Error::Timeout("connect"))));
    assert_busy();
    resume.send(()).unwrap();
    assert_eq!(
        done.recv_timeout(Duration::from_secs(3)).unwrap(),
        (true, true)
    );
    // The worker is detached after timeout. Observe its cleanup through the next reservation.
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while let Err(error) = Reservation::acquire() {
        assert!(matches!(error, Error::Busy));
        assert!(std::time::Instant::now() < deadline, "reservation leaked");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn late_start_does_not_capture_after_caller_leaves() {
    let (resume, wait) = sync_channel(1);
    let (finished, done) = sync_channel(1);
    let start = Device::spawn_worker(Duration::from_millis(50), move |pipe| {
        wait.recv_timeout(Duration::from_secs(3)).unwrap();
        let result = pipe.receive(|_| panic!("late read"));
        finished
            .send(matches!(result, Err(Error::Stopped)))
            .unwrap();
        result
    });
    assert!(matches!(start, Err(Error::Timeout("connect"))));
    resume.send(()).unwrap();
    assert!(done.recv_timeout(Duration::from_secs(3)).unwrap());
}
