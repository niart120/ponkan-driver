//! OS の USB 一覧から候補を探す。D3XX の列挙と接続の予約には触れない。

use crate::{DeviceInfo, Error, Result, supported_product};
use std::ffi::{CStr, CString};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

/// [discover] が返す探索時点の候補。識別情報を所有し、機器を占有しない。
///
/// 使用中の機器も含む。接続するには [crate::enumerate] で得た一覧と
/// [Self::find_in] で照合し、[DeviceInfo::connect] を使う。
#[derive(Debug)]
pub struct DiscoveredDevice {
    id: u32,
    product: &'static str,
    serial: Option<CString>,
    duplicate: bool,
}

impl DiscoveredDevice {
    fn new(vid: u16, pid: u16, name: &[u8], serial: Option<Vec<u8>>) -> Option<Self> {
        Some(Self {
            id: (u32::from(vid) << 16) | u32::from(pid),
            product: supported_product(vid, name)?,
            serial: serial
                .filter(|s| !s.is_empty())
                .and_then(|s| CString::new(s).ok()),
            duplicate: false,
        })
    }

    /// 製品文字列を返す。
    pub fn product(&self) -> &str {
        self.product
    }

    /// OS から得た照合用のシリアル番号を返す。空または取得できなければ `None`。
    /// 複数の機器で同じ値を持つことがある。
    pub fn serial(&self) -> Option<&CStr> {
        self.serial.as_deref()
    }

    /// [crate::enumerate] の結果全体から、この候補に対応する機器を借用する。
    ///
    /// 探索時と列挙時の双方でシリアル番号が一意で、VID/PID と製品文字列も一致する
    /// 場合に限り返す。番号の欠落・重複や対象の消失時は `None` となる。
    /// この照合では OS や D3XX を呼び出さない。
    ///
    /// # Examples
    /// 切り替え先を選んだ後、元の接続を終了してから照合する。
    ///
    /// ```
    /// use ponkan_device::{Device, DiscoveredDevice, Error, enumerate};
    ///
    /// fn switch(current: Device, selected: &DiscoveredDevice) -> Result<Option<Device>, Error> {
    ///     current.disconnect();
    ///     let devices = enumerate()?;
    ///     selected.find_in(&devices).map(|info| info.connect()).transpose()
    /// }
    /// ```
    pub fn find_in<'a>(&self, devices: &'a [DeviceInfo]) -> Option<&'a DeviceInfo> {
        let serial = self.serial()?;
        if self.duplicate {
            return None;
        }
        let mut matches = devices.iter().filter(|d| d.serial() == serial);
        let device = matches.next()?;
        (matches.next().is_none() && device.id == self.id && device.product == self.product)
            .then_some(device)
    }
}

/// OS が認識している対応ボードを探す。接続中も使え、D3XX の導入は不要。
///
/// 呼び出すたびに一覧を取得する。使用中のボードも含み、接続可否は保証しない。
/// 読み取り中に消えた機器や製品を識別できない機器は除く。候補がなければ空になる。
///
/// # Errors
/// OS の一覧自体を取得できない場合は [Error::Discovery] を返す。
pub fn discover() -> Result<Vec<DiscoveredDevice>> {
    let mut devices = platform::scan().map_err(Error::Discovery)?;
    mark_duplicates(&mut devices);
    Ok(devices)
}

// Remember ambiguity even if only one of the boards survives until enumeration.
fn mark_duplicates(devices: &mut [DiscoveredDevice]) {
    devices.sort_unstable_by(|a, b| a.serial.cmp(&b.serial));
    for group in devices.chunk_by_mut(|a, b| a.serial == b.serial) {
        if group.len() > 1 && group[0].serial.is_some() {
            for device in group {
                device.duplicate = true;
            }
        }
    }
}

#[cfg(test)]
mod tests;
