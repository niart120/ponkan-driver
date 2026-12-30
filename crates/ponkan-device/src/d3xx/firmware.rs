//! ファームウェア選択後の待機中に USB 標準のデバイス状態を照会する（ADR 0013）。
use super::{
    AtomicBool, CONFIG_WAIT, Device, Duration, Error, Handle, Ordering, Result, Status, status,
};
use std::time::Instant;

// FT_SETUP_PACKET is passed by value on both supported D3XX ABIs.
#[repr(C)]
pub(super) struct SetupPacket {
    request_type: u8,
    request: u8,
    value: u16,
    index: u16,
    length: u16,
}

const GET_STATUS: SetupPacket = SetupPacket {
    request_type: 0x80, // device-to-host, standard, device
    request: 0,
    value: 0,
    index: 0,
    length: 2,
};

pub(super) type ControlTransfer =
    unsafe extern "system" fn(Handle, SetupPacket, *mut u8, u32, *mut u32) -> Status;

impl Device<'_> {
    pub(super) fn wait_for_firmware(&self, stop: &AtomicBool) -> Result<()> {
        let start = Instant::now();
        wait(
            stop,
            || start.elapsed(),
            std::thread::sleep,
            || {
                // SAFETY: this worker exclusively owns the open handle and keeps the library
                // loaded until the synchronous control transfer returns, even on timeout.
                unsafe { get_status(self.handle, self.api.control) }
            },
        )
    }
}

// SAFETY: handle and transfer must belong to the same live D3XX module.
unsafe fn get_status(handle: Handle, transfer: ControlTransfer) -> Result<()> {
    let mut response = [0u8; GET_STATUS.length as usize];
    let mut count = 0;
    // SAFETY: the setup length and buffer size agree. Both outputs live for the call.
    let code = unsafe {
        transfer(
            handle,
            GET_STATUS,
            response.as_mut_ptr(),
            response.len() as u32,
            &mut count,
        )
    };
    status(code, "FT_ControlTransfer")?;
    // The status bits describe the USB device, not firmware readiness.
    if count != response.len() as u32 {
        return Err(Error::InvalidResponse);
    }
    Ok(())
}

fn wait(
    stop: &AtomicBool,
    elapsed: impl Fn() -> Duration,
    mut sleep: impl FnMut(Duration),
    mut query: impl FnMut() -> Result<()>,
) -> Result<()> {
    // Keep the original settling time. Never replay missed queries in a burst.
    for quarter in 1..=4 {
        let target = CONFIG_WAIT * quarter / 4;
        if stop.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        let remaining = target.saturating_sub(elapsed());
        if remaining.is_zero() {
            continue;
        }
        sleep(remaining);
        if stop.load(Ordering::Acquire) {
            return Err(Error::Stopped);
        }
        if target == CONFIG_WAIT || elapsed() >= CONFIG_WAIT {
            break;
        }
        query()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn query_at_fixed_offsets_and_keep_total_wait() {
        for (cost, expected, total) in [
            (3, vec![50, 100, 150], 200),
            (70, vec![50, 150], 220),
            (210, vec![50], 260),
        ] {
            let now = Cell::new(Duration::ZERO);
            let mut times = Vec::new();
            wait(
                &AtomicBool::new(false),
                || now.get(),
                |d| now.set(now.get() + d),
                || {
                    times.push(now.get().as_millis());
                    now.set(now.get() + Duration::from_millis(cost));
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(times, expected);
            assert_eq!(now.get(), Duration::from_millis(total));
        }
    }

    #[test]
    fn late_wakeup_does_not_send_a_query_after_the_wait() {
        let now = Cell::new(Duration::ZERO);
        wait(
            &AtomicBool::new(false),
            || now.get(),
            |_| now.set(CONFIG_WAIT),
            || unreachable!(),
        )
        .unwrap();
    }

    #[test]
    fn stop_during_sleep_or_control_transfer_blocks_further_io() {
        for during_query in [false, true] {
            let stop = AtomicBool::new(false);
            let mut calls = 0;
            let result = wait(
                &stop,
                || Duration::ZERO,
                |_| {
                    if !during_query {
                        stop.store(true, Ordering::Release);
                    }
                },
                || {
                    calls += 1;
                    stop.store(true, Ordering::Release);
                    Ok(())
                },
            );
            assert!(matches!(result, Err(Error::Stopped)));
            assert_eq!(calls, usize::from(during_query));
        }
    }

    struct Fake {
        code: Status,
        count: u32,
        calls: usize,
    }

    unsafe extern "system" fn transfer(
        handle: Handle,
        setup: SetupPacket,
        buffer: *mut u8,
        len: u32,
        count: *mut u32,
    ) -> Status {
        if (
            setup.request_type,
            setup.request,
            setup.value,
            setup.index,
            setup.length,
            len,
        ) != (0x80, 0, 0, 0, 2, 2)
        {
            return 1;
        }
        // SAFETY: the test provides a live Fake and get_status reserves both outputs.
        unsafe {
            let fake = &mut *handle.cast::<Fake>();
            fake.calls += 1;
            buffer.write(1);
            buffer.add(1).write(0);
            *count = fake.count;
            fake.code
        }
    }

    #[test]
    fn exactly_two_bytes_required_and_control_failures_end_the_wait() {
        assert_eq!(
            (size_of::<SetupPacket>(), align_of::<SetupPacket>()),
            (8, 2)
        );
        assert_eq!(std::mem::offset_of!(SetupPacket, length), 6);
        for (code, count) in [(0, 2), (0, 0), (0, 1), (0, 3), (2, 0), (19, 0), (32, 0)] {
            let mut fake = Fake {
                code,
                count,
                calls: 0,
            };
            let result = wait(
                &AtomicBool::new(false),
                || Duration::ZERO,
                |_| {},
                || {
                    // SAFETY: the callback accesses only this Fake during the call.
                    unsafe { get_status(std::ptr::from_mut(&mut fake).cast(), transfer) }
                },
            );
            match (code, count) {
                (0, 2) => result.unwrap(),
                (0, _) => assert!(matches!(result, Err(Error::InvalidResponse))),
                (2, _) => assert!(matches!(result, Err(Error::Disconnected))),
                (19, _) => assert!(matches!(result, Err(Error::Timeout("FT_ControlTransfer")))),
                _ => assert!(matches!(
                    result,
                    Err(Error::D3xx {
                        function: "FT_ControlTransfer",
                        code: 32
                    })
                )),
            }
            assert_eq!(fake.calls, if (code, count) == (0, 2) { 3 } else { 1 });
        }
    }
}
