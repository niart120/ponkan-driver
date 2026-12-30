use super::DiscoveredDevice;
use crate::VID;
use std::{fs, io, os::unix::fs::MetadataExt, path::Path};

pub(super) fn scan() -> io::Result<Vec<DiscoveredDevice>> {
    scan_dir(Path::new("/sys/bus/usb/devices"))
}

fn scan_dir(root: &Path) -> io::Result<Vec<DiscoveredDevice>> {
    let mut devices = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        // Device names look like 1-2.3. Skip root hubs (usb1) and interfaces (1-2.3:1.0).
        if entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'-' | b'.'))
            && let Some(device) = read_device(&entry.path())
        {
            devices.push(device);
        }
    }
    Ok(devices)
}

fn read_device(path: &Path) -> Option<DiscoveredDevice> {
    let inode = fs::metadata(path).ok()?.ino();
    let candidate = read_attributes(|key| {
        let mut bytes = fs::read(path.join(key)).ok()?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        Some(bytes)
    })?;
    // A different device may already occupy the same USB port.
    (fs::metadata(path).ok()?.ino() == inode).then_some(candidate)
}

fn read_attributes(read: impl Fn(&str) -> Option<Vec<u8>>) -> Option<DiscoveredDevice> {
    let hex = |key| u16::from_str_radix(std::str::from_utf8(&read(key)?).ok()?, 16).ok();
    let vid = hex("idVendor")?;
    if vid != VID {
        return None;
    }
    let pid = hex("idProduct")?;
    // Read a required attribute last: a missing serial can also mean unplug.
    let serial = read("serial");
    DiscoveredDevice::new(vid, pid, &read("product")?, serial)
}

#[test]
fn unplug_during_serial_lookup_is_not_an_anonymous_board() {
    let present = std::cell::Cell::new(true);
    let found = read_attributes(|key| match key {
        "idVendor" => Some(b"0403".to_vec()),
        "idProduct" => Some(b"601e".to_vec()),
        "serial" => {
            present.set(false);
            None
        }
        "product" if present.get() => Some(b"N3DSXL".to_vec()),
        _ => None,
    });
    assert!(!present.get());
    assert!(found.is_none());
}

#[test]
fn sysfs_rescan_while_reserved() -> io::Result<()> {
    use crate::{Reservation, tests::RESERVATION_TESTS};
    use std::time::{SystemTime, UNIX_EPOCH};

    let _serial = RESERVATION_TESTS.lock().unwrap();
    let _reservation = Reservation::acquire().unwrap();
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("ponkan-{}-{stamp}", std::process::id()));
    fs::create_dir(&root)?;
    for node in ["usb1", "1-2.3:1.0", "1-2.3"] {
        let dir = root.join(node);
        fs::create_dir(&dir)?;
        fs::write(dir.join("idVendor"), "0403\n")?;
        fs::write(dir.join("idProduct"), "601e\n")?;
        fs::write(dir.join("product"), "N3DSXL.2\n")?;
    }
    let board = root.join("1-2.3");
    let first = scan_dir(&root)?;
    assert_eq!(first.len(), 1);
    assert!(first[0].serial().is_none());
    fs::write(board.join("serial"), " A \n")?;
    let second = scan_dir(&root)?;
    assert_eq!(second[0].serial(), Some(c" A "));
    fs::remove_file(board.join("product"))?;
    assert!(scan_dir(&root)?.is_empty());
    fs::remove_dir_all(&root)?;
    assert_eq!(scan_dir(&root).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(matches!(Reservation::acquire(), Err(crate::Error::Busy)));
    Ok(())
}
