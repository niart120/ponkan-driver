//! 初期化の排出期限と構成応答の上限は両 OS で共通。
use super::{
    AtomicBool, Device, Duration, Error, InitResult, Result, check_stop, platform::DRAIN_TIMEOUT,
};
use std::time::Instant;

pub(super) const DRAIN_LIMIT: Duration = Duration::from_millis(750);
pub(super) struct Drain<'a> {
    pub(super) deadline: Instant,
    pub(super) stop: &'a AtomicBool,
}

impl Drain<'_> {
    pub(super) fn check(&self) -> InitResult<()> {
        check_stop(self.stop)?;
        if Instant::now() >= self.deadline {
            return Err(DRAIN_TIMEOUT);
        }
        Ok(())
    }

    pub(super) fn until_empty(
        &self,
        mut read: impl FnMut() -> InitResult<usize>,
    ) -> InitResult<()> {
        loop {
            self.check()?;
            if read()? == 0 {
                // The final abort may itself have blocked.
                return self.check();
            }
        }
    }
}

// Request whole bulk packets at both High Speed (512) and SuperSpeed (1024).
// The protocol still accepts at most 16 bytes per configuration response.
const CONFIG_TRANSFER: usize = 1024;

fn copy_config(packet: &[u8], response: &mut [u8; 16]) -> Result<usize> {
    response
        .get_mut(..packet.len())
        .ok_or(Error::InvalidResponse)?
        .copy_from_slice(packet);
    Ok(packet.len())
}

impl Device<'_> {
    pub(super) fn drain(&self, stop: &AtomicBool, start: Instant) -> InitResult<()> {
        let drain = Drain {
            deadline: start + DRAIN_LIMIT,
            stop,
        };
        let mut buffer = vec![0; 0x100000];
        drain.until_empty(|| self.read_initial(&mut buffer, Some(&drain)))
    }

    pub(super) fn read_config(&self, buffer: &mut [u8; 16]) -> InitResult<usize> {
        let mut packet = [0; CONFIG_TRANSFER];
        let n = self.read_initial(&mut packet, None)?;
        let len = copy_config(&packet[..n], buffer)?;
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;
    #[test]
    fn config_accepts_short_responses_but_never_truncates_a_long_transfer() {
        let packet = [0x5a; CONFIG_TRANSFER];
        for n in [4, 6, 8, 16] {
            let mut response = [0; 16];
            assert_eq!(copy_config(&packet[..n], &mut response).unwrap(), n);
            assert_eq!(response[..n], packet[..n]);
        }
        for n in [17, 512, 1024] {
            let mut response = [0; 16];
            assert!(matches!(
                copy_config(&packet[..n], &mut response),
                Err(Error::InvalidResponse)
            ));
            assert_eq!(response, [0; 16]);
        }
    }

    fn drain_result(result: InitResult<()>) -> Result<()> {
        result?;
        Ok(())
    }

    #[test]
    fn drain_stops_before_another_read_or_accepting_late_cleanup() {
        for n in [0, 1] {
            let stop = AtomicBool::new(false);
            let drain = Drain {
                stop: &stop,
                deadline: Instant::now() + DRAIN_LIMIT,
            };
            let result = drain.until_empty(|| {
                stop.store(true, Ordering::Release);
                Ok(n)
            });
            assert!(matches!(drain_result(result), Err(Error::Stopped)));
            assert!(matches!(
                drain_result(drain.until_empty(|| unreachable!())),
                Err(Error::Stopped)
            ));
            let stop = AtomicBool::new(false);
            let drain = Drain {
                stop: &stop,
                deadline: Instant::now() + Duration::from_millis(5),
            };
            let result = drain.until_empty(|| {
                std::thread::sleep(Duration::from_millis(10));
                Ok(n)
            });
            assert!(matches!(drain_result(result), Err(Error::Timeout("drain"))));
            assert!(matches!(
                drain_result(drain.until_empty(|| unreachable!())),
                Err(Error::Timeout("drain"))
            ));
        }
    }

    #[test]
    fn drain_does_not_reset_its_deadline_after_progress() {
        let stop = AtomicBool::new(false);
        let drain = Drain {
            stop: &stop,
            deadline: Instant::now() + Duration::from_millis(20),
        };
        let mut reads = 0;
        let result = drain.until_empty(|| {
            reads += 1;
            assert!(reads < 100);
            std::thread::sleep(Duration::from_millis(2));
            Ok(8190)
        });
        assert!(matches!(drain_result(result), Err(Error::Timeout("drain"))));
    }
}
