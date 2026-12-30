use super::DiscoveredDevice;
use crate::VID;
use std::io;
use windows_sys::{
    Win32::{
        Devices::{
            DeviceAndDriverInstallation::{
                CM_DEVCAP_UNIQUEID, CM_GETIDLIST_FILTER_ENUMERATOR, CM_GETIDLIST_FILTER_PRESENT,
                CM_Get_DevNode_PropertyW, CM_Get_Device_ID_List_SizeW, CM_Get_Device_ID_ListW,
                CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW, CR_BUFFER_SMALL, CR_SUCCESS,
            },
            Properties::{
                DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_Capabilities,
                DEVPROP_TYPE_STRING, DEVPROP_TYPE_UINT32,
            },
        },
        Foundation::DEVPROPKEY,
    },
    core::w,
};

pub(super) fn scan() -> io::Result<Vec<DiscoveredDevice>> {
    let ids = present_ids()?;
    Ok(ids
        .split_inclusive(|&c| c == 0)
        .take_while(|item| item.len() > 1)
        .filter_map(read_device)
        .collect())
}

fn present_ids() -> io::Result<Vec<u16>> {
    let flags = CM_GETIDLIST_FILTER_ENUMERATOR | CM_GETIDLIST_FILTER_PRESENT;
    // A device can arrive between the size query and the list call.
    for _ in 0..3 {
        let mut len = 0;
        // SAFETY: the filter is NUL-terminated and len is writable.
        let status = unsafe { CM_Get_Device_ID_List_SizeW(&mut len, w!("USB"), flags) };
        if status != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "CM_Get_Device_ID_List_SizeW: CONFIGRET {status}"
            )));
        }
        let mut ids = vec![0; len as usize];
        // SAFETY: len counts UTF-16 code units, and ids holds that many writable units.
        let status = unsafe { CM_Get_Device_ID_ListW(w!("USB"), ids.as_mut_ptr(), len, flags) };
        match status {
            CR_SUCCESS => return Ok(ids),
            CR_BUFFER_SMALL => continue,
            _ => {
                return Err(io::Error::other(format!(
                    "CM_Get_Device_ID_ListW: CONFIGRET {status}"
                )));
            }
        }
    }
    Err(io::Error::other(format!(
        "CM_Get_Device_ID_ListW: CONFIGRET {CR_BUFFER_SMALL}"
    )))
}

fn instance(id: &str) -> Option<(u16, &str)> {
    let (bus, rest) = id.split_once('\\')?;
    let (hardware, suffix) = rest.split_once('\\')?;
    let (vid, pid) = hardware.split_once('&')?;
    let parse = |field: &str, expected: &str| {
        let (key, value) = field.split_once('_')?;
        if !key.eq_ignore_ascii_case(expected) || value.len() != 4 {
            return None;
        }
        u16::from_str_radix(value, 16).ok()
    };
    // Only the physical node has a bare VID_xxxx&PID_xxxx, without an &MI_nn suffix.
    if !bus.eq_ignore_ascii_case("USB") || parse(vid, "VID")? != VID {
        return None;
    }
    Some((parse(pid, "PID")?, suffix))
}

fn read_device(item: &[u16]) -> Option<DiscoveredDevice> {
    let id = String::from_utf16(item.strip_suffix(&[0])?).ok()?;
    let (pid, suffix) = instance(&id)?;
    let mut dev = 0;
    // SAFETY: item includes its terminating NUL and dev is a writable DEVINST.
    if unsafe { CM_Locate_DevNodeW(&mut dev, item.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) }
        != CR_SUCCESS
    {
        return None;
    }
    read_properties(pid, suffix, |key, kind, buf| property(dev, key, kind, buf))
}

fn read_properties(
    pid: u16,
    suffix: &str,
    mut read: impl FnMut(&DEVPROPKEY, u32, &mut [u16]) -> Option<usize>,
) -> Option<DiscoveredDevice> {
    let mut caps = [0u16; 2];
    let unique = read(&DEVPKEY_Device_Capabilities, DEVPROP_TYPE_UINT32, &mut caps) == Some(2)
        && u32::from(caps[0]) & CM_DEVCAP_UNIQUEID != 0;
    // A failed capabilities query may mean removal. Require the product afterwards.
    let mut buf = [0u16; 256];
    let len = read(
        &DEVPKEY_Device_BusReportedDeviceDesc,
        DEVPROP_TYPE_STRING,
        &mut buf,
    )?;
    let product = String::from_utf16(buf.get(..len)?.strip_suffix(&[0])?).ok()?;
    // A port-derived instance ID is not a board serial number.
    DiscoveredDevice::new(
        VID,
        pid,
        product.as_bytes(),
        unique.then(|| suffix.as_bytes().to_vec()),
    )
}

fn property(dev: u32, key: &DEVPROPKEY, kind: u32, buf: &mut [u16]) -> Option<usize> {
    let mut bytes = u32::try_from(size_of_val(buf)).ok()?;
    let mut ty = 0;
    // SAFETY: key and outputs live through the call. The buffer size is in bytes.
    let status = unsafe {
        CM_Get_DevNode_PropertyW(dev, key, &mut ty, buf.as_mut_ptr().cast(), &mut bytes, 0)
    };
    (status == CR_SUCCESS && ty == kind && bytes.is_multiple_of(2)).then_some(bytes as usize / 2)
}

#[test]
fn missing_capabilities_are_tolerated_only_if_the_product_is_still_present() {
    for unplug in [false, true] {
        let mut present = true;
        let found = read_properties(0x601e, "port", |_, kind, buf| match kind {
            DEVPROP_TYPE_UINT32 => {
                present = !unplug;
                None
            }
            DEVPROP_TYPE_STRING if present => {
                let product: Vec<_> = "N3DSXL\0".encode_utf16().collect();
                buf[..product.len()].copy_from_slice(&product);
                Some(product.len())
            }
            _ => None,
        });
        if unplug {
            assert!(found.is_none());
        } else {
            assert!(found.unwrap().serial().is_none());
        }
    }
}

#[test]
fn only_the_physical_usb_node_supplies_the_instance_suffix() {
    assert_eq!(
        instance(r"USB\VID_0403&PID_601E\AbC"),
        Some((0x601e, "AbC"))
    );
    assert_eq!(
        instance(r"usb\vid_0403&pid_601f\AbC"),
        Some((0x601f, "AbC"))
    );
    for id in [
        r"USB\VID_0403&PID_601E&MI_00\7&123&0&0000",
        r"USB\VID_0001&PID_601E\AbC",
        r"USB\VID_0403&PID_GGGG\AbC",
        r"USB\ROOT_HUB30\1",
    ] {
        assert!(instance(id).is_none());
    }
}
