use super::*;
use crate::{VID, tests::board};

fn candidate(serial: &[u8]) -> DiscoveredDevice {
    DiscoveredDevice::new(VID, 0x601e, b"N3DSXL", Some(serial.to_vec())).unwrap()
}

#[test]
fn match_by_serial_and_product_across_reordering() {
    let selected = candidate(b" A ");
    assert_eq!(selected.product(), "N3DSXL");
    assert_eq!(selected.serial(), Some(c" A "));
    let mut available = [board(c"A"), board(c" A ")];
    available[1].index = 9;
    assert_eq!(selected.find_in(&available).unwrap().index(), 9);
    available.swap(0, 1);
    assert!(std::ptr::eq(
        selected.find_in(&available).unwrap(),
        &available[0]
    ));
    assert!(selected.find_in(&available[1..]).is_none());
    available[0].id ^= 1;
    assert!(selected.find_in(&available).is_none());
    available[0].id ^= 1;
    available[0].product = "N3DSXL.2";
    assert!(selected.find_in(&available).is_none());
}

#[test]
fn missing_or_duplicate_serial_cannot_select_a_board() {
    for serial in [b"".as_slice(), b"A\0B"] {
        let device = candidate(serial);
        assert!(device.serial().is_none());
        assert!(device.find_in(&[board(c"")]).is_none());
    }
    let mut found = [candidate(b"B"), candidate(b"A"), candidate(b"B")];
    found[2].product = "N3DSXL.2";
    mark_duplicates(&mut found);
    for device in found {
        let serial = device.serial().unwrap();
        let mut one = board(serial);
        one.product = device.product;
        assert_eq!(device.find_in(&[one]).is_some(), serial == c"A");
    }
    let mut available = [board(c"B"), board(c"B")];
    available[1].product = "N3DSXL.2";
    assert!(candidate(b"B").find_in(&available).is_none());
}

#[test]
fn only_exact_supported_products_are_candidates() {
    assert!(DiscoveredDevice::new(0x1234, 0x601e, b"N3DSXL", None).is_none());
    for name in [b"N3DSXL.2 ".as_slice(), b"n3dsxl", b"FT600"] {
        assert!(DiscoveredDevice::new(VID, 0x601e, name, None).is_none());
    }
    let device = DiscoveredDevice::new(VID, 0x601f, b"N3DSXL.2", None).unwrap();
    assert_eq!(device.product(), "N3DSXL.2");
    assert!(device.serial().is_none());
}
