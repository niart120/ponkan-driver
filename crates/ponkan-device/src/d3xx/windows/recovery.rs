//! ADR 0008, 0010, 0023: retry once after disappearance and unique reappearance.
use super::InitError;
use crate::d3xx::{Api, AtomicBool, Device, DeviceInfo, Duration, Entry, Error, Ordering, Result};
use std::{ffi::CString, time::Instant};

#[derive(Default)]
struct Inventory {
    available: Vec<DeviceInfo>,
    excluded: Vec<CString>,
    only_blank_busy: bool,
    has_unrelated: bool,
}

impl Api {
    pub(crate) fn connect(&self, candidate: &DeviceInfo, stop: &AtomicBool) -> Result<Device<'_>> {
        connect(
            candidate,
            self.inventory()?,
            stop,
            || self.inventory(),
            |reset| self.open_initialized(candidate, stop, reset),
        )
    }

    fn inventory(&self) -> Result<Inventory> {
        let mut found = Inventory::default();
        found.available = self.scan(|count, entry| found.exclude(count, entry))?;
        Ok(found)
    }
}

const WINDOW: Duration = Duration::from_secs(2);
const INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, PartialEq)]
enum Presence {
    BlankBusy,
    Empty,
    Missing,
    Unique,
    Uncertain,
}

impl Inventory {
    fn exclude(&mut self, count: u32, entry: Entry<'_>) {
        if entry.flags & 1 != 0 || !entry.serial.is_empty() {
            // D3XX may hide the identity of an open device.
            self.only_blank_busy = count == 1
                && entry.flags == 1
                && entry.id == 0
                && entry.location == 0
                && entry.name.is_empty()
                && entry.serial.is_empty();
            self.excluded.push(entry.serial.to_owned());
        } else {
            // Unsupported idle devices without a serial still count towards the raw list size.
            self.has_unrelated = true;
        }
    }

    fn presence(&self, target: &DeviceInfo) -> Presence {
        if self.only_blank_busy {
            return Presence::BlankBusy;
        }
        if !self.has_unrelated && self.available.is_empty() && self.excluded.is_empty() {
            return Presence::Empty;
        }
        if target.serial.is_empty()
            || self
                .excluded
                .iter()
                .any(|s| s.is_empty() || *s == target.serial)
        {
            return Presence::Uncertain;
        }
        let mut same = self
            .available
            .iter()
            .filter(|item| item.serial == target.serial);
        match same.next() {
            None => Presence::Missing,
            Some(item) if item.matches(target) && same.next().is_none() => Presence::Unique,
            _ => Presence::Uncertain,
        }
    }
}

pub(super) enum PortReset {
    Disabled,
    Allowed,
    Sent,
}

impl PortReset {
    pub(super) fn on_spi_error(
        &mut self,
        error: &InitError,
        stop: &AtomicBool,
        reset: impl FnOnce() -> bool,
    ) {
        if matches!(self, Self::Allowed)
            && matches!(error, InitError::DrainTimeout | InitError::ConfigTimeout)
            && !stop.load(Ordering::Acquire)
        {
            *self = if reset() { Self::Sent } else { Self::Disabled };
        }
    }
}

// These statuses only warrant checking for disappearance. Neither proves a disconnect.
fn should_check_removal(error: &Error) -> bool {
    matches!(
        error,
        Error::D3xx {
            function: super::WRITE,
            code: 32, // FT_OTHER_ERROR
        } | Error::D3xx {
            function: "FT_Create",
            code: 3, // FT_DEVICE_NOT_OPENED
        }
    )
}

fn connect<T>(
    target: &DeviceInfo,
    initial: Inventory,
    stop: &AtomicBool,
    mut scan: impl FnMut() -> Result<Inventory>,
    mut initialize: impl FnMut(&mut PortReset) -> Result<T>,
) -> Result<T> {
    crate::d3xx::check_target(
        target,
        &initial.available,
        initial.excluded.contains(&target.serial),
    )?;
    let unique = initial.presence(target) == Presence::Unique;
    let mut reset = if unique {
        PortReset::Allowed
    } else {
        PortReset::Disabled
    };
    // initialize owns the first handle. Its Drop finishes before the window starts.
    let first = match initialize(&mut reset) {
        Err(e) if unique && (matches!(reset, PortReset::Sent) || should_check_removal(&e)) => e,
        result => return result,
    };
    let start = Instant::now();
    let remaining = || {
        if stop.load(Ordering::Acquire) {
            Duration::ZERO
        } else {
            WINDOW.saturating_sub(start.elapsed())
        }
    };
    if !reappeared(
        || scan().map(|list| list.presence(target)),
        remaining,
        std::thread::sleep,
    ) || remaining().is_zero()
    {
        return Err(first);
    }
    initialize(&mut PortReset::Disabled).map_err(|_| first)
}

fn reappeared(
    mut scan: impl FnMut() -> Result<Presence>,
    remaining: impl Fn() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> bool {
    let mut previous = None;
    while !remaining().is_zero() {
        let state = scan();
        let left = remaining();
        if left.is_zero() {
            return false;
        }
        // A single blank busy row can precede removal. It is never proof of
        // removal: the very next scan must have zero D3XX entries.
        match (&previous, &state) {
            (None, Ok(Presence::BlankBusy)) | (_, Ok(Presence::Empty)) => {}
            (Some(Presence::BlankBusy), _) => return false,
            (_, Ok(Presence::Unique)) => return previous.is_some(),
            (_, Ok(Presence::Missing)) => {}
            _ => return false,
        }
        if left <= INTERVAL {
            return false;
        }
        previous = state.ok();
        sleep(INTERVAL);
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn board(serial: &str) -> DeviceInfo {
        DeviceInfo {
            index: 1,
            location: 22,
            serial: CString::new(serial).unwrap(),
            product: "N3DSXL.2",
            id: 0x0403601e,
        }
    }

    fn visible() -> Inventory {
        Inventory {
            available: vec![board("one")],
            ..Inventory::default()
        }
    }

    fn write_error() -> Error {
        Error::D3xx {
            function: "FT_WritePipe",
            code: 32,
        }
    }

    #[test]
    fn blank_busy_requires_immediate_empty_inventory_before_unique_return() {
        use Presence::*;
        let excluded = |count, flags, serial| {
            let mut found = Inventory::default();
            found.exclude(
                count,
                Entry {
                    flags,
                    id: 0,
                    location: 0,
                    name: b"",
                    serial,
                },
            );
            found.presence(&board("one"))
        };
        assert_eq!(excluded(1, 1, c""), BlankBusy);
        assert_eq!(excluded(2, 1, c""), Uncertain);
        assert_eq!(excluded(1, 1, c"one"), Uncertain);
        assert_eq!(excluded(1, 0, c""), Missing);
        let check = |states: Vec<Presence>| {
            let mut scans = states.into_iter();
            let mut waits = 0;
            let retry = reappeared(
                || Ok(scans.next().unwrap()),
                || WINDOW,
                |gap| {
                    assert_eq!(gap, INTERVAL);
                    waits += 1;
                },
            );
            assert_eq!(scans.len(), 0);
            (retry, waits)
        };
        assert_eq!(check(vec![BlankBusy, Empty, Unique]), (true, 2));
        assert_eq!(check(vec![BlankBusy, Unique]), (false, 1));
        assert_eq!(check(vec![BlankBusy, BlankBusy]), (false, 1));
        assert_eq!(check(vec![BlankBusy, Missing]), (false, 1));
        assert_eq!(check(vec![BlankBusy, Uncertain]), (false, 1));
        assert_eq!(check(vec![Empty, BlankBusy]), (false, 1));
        assert_eq!(check(vec![BlankBusy, Empty, Uncertain]), (false, 2));
    }

    #[test]
    fn both_eligible_errors_retry_once_after_disappearance() {
        for error in [
            write_error(),
            Error::D3xx {
                function: "FT_Create",
                code: 3,
            },
        ] {
            let mut returned = visible();
            returned.available[0].index = 4;
            returned.available[0].location = 5;
            let mut scans = [Inventory::default(), returned].into_iter();
            let mut attempts = [Err(error), Ok(42)].into_iter();
            let result = connect(
                &board("one"),
                visible(),
                &AtomicBool::new(false),
                || Ok(scans.next().unwrap()),
                |_| attempts.next().unwrap(),
            );
            assert_eq!(result.unwrap(), 42);
            assert_eq!(attempts.len(), 0);
            assert_eq!(scans.len(), 0);
        }
    }

    #[test]
    fn spi_timeouts_reset_then_retry_only_once() {
        for succeeds in [true, false] {
            let stop = AtomicBool::new(false);
            let mut scans = [Inventory::default(), visible()].into_iter();
            let mut resets = 0;
            let mut attempts = 0;
            let result = connect(
                &board("one"),
                visible(),
                &stop,
                || Ok(scans.next().unwrap()),
                |reset| {
                    attempts += 1;
                    if attempts == 2 && succeeds {
                        return Ok(());
                    }
                    let error = if attempts == 1 && !succeeds {
                        InitError::ConfigTimeout
                    } else {
                        InitError::DrainTimeout
                    };
                    reset.on_spi_error(&error, &stop, || {
                        resets += 1;
                        true
                    });
                    Err(error.into())
                },
            );
            assert_eq!((attempts, resets, scans.len()), (2, 1, 0));
            if succeeds {
                result.unwrap();
            } else {
                assert!(matches!(result, Err(Error::Timeout("D3XX bulk read"))));
            }
        }
    }

    #[test]
    fn failed_reset_or_stop_keeps_timeout_without_polling() {
        for stopped in [false, true] {
            let stop = AtomicBool::new(false);
            let mut calls = 0;
            let result: Result<()> = connect(
                &board("one"),
                visible(),
                &stop,
                || panic!("unexpected scan"),
                |reset| {
                    stop.store(stopped, Ordering::Release);
                    let error = InitError::DrainTimeout;
                    reset.on_spi_error(&error, &stop, || {
                        calls += 1;
                        false
                    });
                    Err(error.into())
                },
            );
            assert!(matches!(result, Err(Error::Timeout("drain"))));
            assert_eq!(calls, usize::from(!stopped));
        }
    }

    #[test]
    fn no_polling_for_other_errors_or_uncertain_identity() {
        for error in [
            Error::D3xx {
                function: "FT_ControlTransfer",
                code: 32,
            },
            Error::Timeout("drain"),
            Error::Timeout("D3XX bulk read"),
            Error::Timeout("FT_ControlTransfer"),
            Error::D3xx {
                function: "D3XX bulk read",
                code: 32,
            },
            Error::D3xx {
                function: "FT_Create",
                code: 32,
            },
            Error::D3xx {
                function: "FT_WritePipe",
                code: 3,
            },
            Error::Timeout("FT_ReadPipe"),
            Error::Timeout("FT_WritePipe"),
            Error::Disconnected,
            Error::InvalidResponse,
        ] {
            let mut error = Some(error);
            let result: Result<()> = connect(
                &board("one"),
                visible(),
                &AtomicBool::new(false),
                || panic!("unexpected scan"),
                |reset| {
                    let error = InitError::Other(error.take().unwrap());
                    reset.on_spi_error(&error, &AtomicBool::new(false), || {
                        panic!("unexpected reset")
                    });
                    Err(error.into())
                },
            );
            assert!(result.is_err());
        }
        let anonymous = Inventory {
            available: vec![board("")],
            ..Inventory::default()
        };
        // A busy row with no identity permits the first open but rules out a retry.
        let mut unknown_busy = visible();
        unknown_busy.excluded.push(CString::default());
        for (target, initial) in [(board(""), anonymous), (board("one"), unknown_busy)] {
            let result: Result<()> = connect(
                &target,
                initial,
                &AtomicBool::new(false),
                || panic!("unexpected scan"),
                |reset| {
                    assert!(matches!(reset, PortReset::Disabled));
                    Err(write_error())
                },
            );
            assert!(matches!(result, Err(Error::D3xx { code: 32, .. })));
        }
    }

    #[test]
    fn missing_or_duplicate_serial_prevents_first_open() {
        let mut duplicate = visible();
        duplicate.available.push(board("one"));
        let mut excluded = visible();
        excluded.excluded.push(c"one".into());
        for initial in [Inventory::default(), duplicate, excluded] {
            let result: Result<()> = connect(
                &board("one"),
                initial,
                &AtomicBool::new(false),
                || panic!("unexpected scan"),
                |_| panic!("unexpected open"),
            );
            assert!(matches!(result, Err(Error::Disconnected)));
        }
    }

    #[test]
    fn no_retry_if_present_busy_ambiguous_or_enumeration_failed() {
        let mut duplicate = visible();
        duplicate.available.push(board("one"));
        let mut changed = visible();
        changed.available[0].id += 1;
        let mut other_product = visible();
        other_product.available[0].product = "N3DSXL";
        for scan in [
            Ok(visible()),
            Ok(duplicate),
            Ok(changed),
            Ok(other_product),
            Ok(Inventory {
                excluded: vec![CString::new("one").unwrap()],
                ..Inventory::default()
            }),
            Ok(Inventory {
                excluded: vec![CString::default()],
                ..Inventory::default()
            }),
            Err(Error::Disconnected),
        ] {
            let mut scan = Some(scan);
            let mut error = Some(write_error());
            let result: Result<()> = connect(
                &board("one"),
                visible(),
                &AtomicBool::new(false),
                || scan.take().unwrap(),
                |_| Err(error.take().unwrap()),
            );
            assert!(matches!(
                result,
                Err(Error::D3xx {
                    function: "FT_WritePipe",
                    code: 32
                })
            ));
            assert!(scan.is_none());
        }
    }

    #[test]
    fn cancellation_while_scanning_prevents_second_open() {
        let stop = AtomicBool::new(false);
        let mut first = Some(write_error());
        let mut scans = 0;
        let result: Result<()> = connect(
            &board("one"),
            visible(),
            &stop,
            || {
                scans += 1;
                if scans == 1 {
                    return Ok(Inventory::default());
                }
                stop.store(true, Ordering::Release);
                Ok(visible())
            },
            |_| Err(first.take().unwrap()),
        );
        assert!(matches!(result, Err(Error::D3xx { code: 32, .. })));
        assert_eq!(scans, 2);
    }

    #[test]
    fn second_failure_keeps_first_and_does_not_loop() {
        let mut scans = [Inventory::default(), visible()].into_iter();
        let mut errors = [
            write_error(),
            Error::D3xx {
                function: "FT_Create",
                code: 3,
            },
        ]
        .into_iter();
        let result: Result<()> = connect(
            &board("one"),
            visible(),
            &AtomicBool::new(false),
            || Ok(scans.next().unwrap()),
            |reset| {
                if errors.len() == 1 {
                    assert!(matches!(reset, PortReset::Disabled));
                }
                Err(errors.next().unwrap())
            },
        );
        assert_eq!(errors.len(), 0);
        assert!(matches!(
            result,
            Err(Error::D3xx {
                function: "FT_WritePipe",
                code: 32
            })
        ));
    }

    #[test]
    fn fixed_deadline_counts_scan_duration_and_prevents_late_open() {
        let elapsed = Cell::new(Duration::ZERO);
        let mut scans = 0;
        assert!(!reappeared(
            || {
                scans += 1;
                if scans == 1 {
                    elapsed.set(Duration::from_millis(10));
                    Ok(Presence::Missing)
                } else {
                    assert_eq!(elapsed.get(), Duration::from_millis(60));
                    elapsed.set(WINDOW);
                    Ok(Presence::Unique)
                }
            },
            || WINDOW.saturating_sub(elapsed.get()),
            |gap| elapsed.set(elapsed.get() + gap)
        ));
        assert_eq!(scans, 2);
        elapsed.set(Duration::ZERO);
        assert!(!reappeared(
            || Ok(Presence::Missing),
            || WINDOW.saturating_sub(elapsed.get()),
            |gap| elapsed.set(elapsed.get() + gap)
        ));
        assert_eq!(elapsed.get(), WINDOW - INTERVAL);
        assert!(!reappeared(
            || panic!("late scan"),
            || Duration::ZERO,
            |_| panic!("late sleep")
        ));
    }
}
