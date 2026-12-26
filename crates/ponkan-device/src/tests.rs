use super::*;
use ponkan_core::protocol::VIDEO_BYTES;

#[test]
fn startup_failure_reaches_caller() {
    let result = Device::start(|_| Err(Error::Disconnected));
    assert!(matches!(result, Err(Error::Disconnected)));
}

#[test]
fn short_read_then_valid_transfers_then_disconnect() -> Result<()> {
    for mark in [11u8, 22] {
        let before = clock_100ns();
        let mut device = Device::start(move |pipe| {
            let mut n = 0;
            let mut buffers = [0; 2];
            pipe.receive(|data| {
                let i = n % 2;
                if n < 2 {
                    buffers[i] = data.as_ptr() as usize;
                } else {
                    assert_ne!(buffers[0], buffers[1]);
                    assert_eq!(buffers[i], data.as_ptr() as usize);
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
        assert!(matches!(
            device.read(),
            Err(Error::Packet(PacketLengthError { actual: 2 }))
        ));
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

#[test]
fn timeout_is_terminal() -> Result<()> {
    let mut device = Device::start(|pipe| pipe.receive(|_| Err(Error::Timeout("read"))))?;
    assert!(matches!(device.read(), Err(Error::Timeout("read"))));
    assert!(matches!(device.read(), Err(Error::Stopped)));
    Ok(())
}

#[test]
fn reader_can_stop_with_both_buffers_in_flight() -> Result<()> {
    let (tx, rx) = sync_channel(2);
    let device = Device::start(move |pipe| {
        pipe.receive(|_| {
            tx.send(()).unwrap();
            Ok(VIDEO_BYTES)
        })
    })?;
    for _ in 0..2 {
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    }
    device.disconnect();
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
    let (tx, rx) = sync_channel(1);
    let mut device = Device::start(move |pipe| {
        pipe.receive(|_| {
            rx.recv().map_err(|_| Error::Stopped)?;
            Ok(VIDEO_BYTES)
        })
    })?;
    assert!(matches!(device.read(), Err(Error::WaitTimeout)));
    tx.send(()).unwrap();
    drop(tx);
    assert!(device.read()?.pcm.is_empty());
    Ok(())
}
