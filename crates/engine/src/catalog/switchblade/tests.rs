use super::*;
use nusb::descriptors::ConfigurationDescriptor;

#[test]
fn require_the_vendor_pipes_and_separate_hid_interfaces() {
    // Identifying fields from the 0116 and 0114 descriptors. Class-specific
    // descriptors and the unused alternate pointer layout are omitted.
    let data = [
        9, 2, 80, 0, 4, 1, 0, 0x80, 50, 9, 4, 0, 0, 1, 3, 1, 2, 0, 7, 5, 0x81, 3, 8, 0, 1, 9, 4, 1,
        0, 1, 3, 0, 1, 0, 7, 5, 0x82, 3, 16, 0, 1, 9, 4, 2, 0, 1, 3, 1, 1, 0, 7, 5, 0x83, 3, 8, 0,
        1, 9, 4, 3, 0, 2, 255, 240, 0, 0, 7, 5, 1, 2, 0, 2, 0, 7, 5, 2, 2, 0, 2, 0,
    ];
    let accepts = |bytes: &[u8]| ConfigurationDescriptor::new(bytes).is_some_and(usb::compatible);
    assert!(accepts(&data));
    for (index, value) in [
        (4, 3),
        (5, 2),
        (16, 1),
        (59, 2),
        (60, 1),
        (61, 1),
        (62, 3),
        (63, 0),
        (68, 0x81),
        (69, 3),
        (71, 1),
        (75, 1),
        (75, 0x82),
        (78, 1),
    ] {
        let mut wrong = data;
        wrong[index] = value;
        assert!(!accepts(&wrong), "byte {index}");
    }
    assert!(!accepts(&data[..79]));
}

#[test]
fn each_frame_uses_its_exact_endpoint_header_and_payload() -> Result<()> {
    let mut screens = Screens::blank(Target::PANEL);
    for key in Target::keys() {
        screens.set(key, Some(Frame(vec![key.0; key.bytes()].into())))?;
    }
    let headers = [
        [1, 0, 0, 799, 479, 705],
        [1, 9, 318, 124, 433, 251],
        [1, 178, 318, 293, 433, 281],
        [1, 346, 318, 461, 433, 25],
        [1, 515, 318, 630, 433, 251],
        [1, 683, 318, 798, 433, 315],
        [1, 9, 151, 124, 266, 489],
        [1, 178, 151, 293, 266, 11],
        [1, 346, 151, 461, 266, 267],
        [1, 515, 151, 630, 266, 489],
        [1, 683, 151, 798, 266, 41],
    ];
    let mut transfers = 0;
    let sent = usb::transfer(&screens, |address, data| {
        let screen = transfers / 2;
        assert_eq!(address, if screen == 0 { 1 } else { 2 });
        if transfers % 2 == 0 {
            assert_eq!(data, headers[screen].map(u16::to_be_bytes).as_flattened());
        } else {
            assert_eq!(data.len(), if screen == 0 { 768000 } else { 26450 });
            assert!(data.iter().all(|&byte| byte == screen as u8));
        }
        transfers += 1;
        Ok(data.len())
    })?;
    assert_eq!((sent, transfers), (11, 22));
    let mut log = Vec::new();
    usb::transfer(&screens.only(Target(8)), |ep, data| {
        log.push((ep, data.len()));
        Ok(data.len())
    })?;
    assert_eq!(log, [(2, 12), (2, 26450)]);
    Ok(())
}

#[test]
fn abort_on_short_write_or_error_even_mid_set() {
    let mut screens = Screens::blank(Target(1));
    screens.0[2] = screens.0[1].clone();
    for stop in 1..=4 {
        for fail in [true, false] {
            let mut calls = 0;
            let result = usb::transfer(&screens, |_, data| {
                calls += 1;
                if stop == calls {
                    ensure!(!fail, "Simulated transport error");
                    return Ok(data.len() - 1);
                }
                Ok(data.len())
            });
            assert!(result.is_err());
            assert_eq!(calls, stop);
        }
    }
}

#[test]
fn raster_matches_preview_and_bounded_portable_profile() -> Result<()> {
    use image::{Rgba, RgbaImage};
    let mut src = RgbaImage::new(115, 115);
    for (x, color) in [
        [255, 0, 0, 255],
        [0, 255, 0, 255],
        [0, 0, 255, 255],
        [255, 255, 255, 0],
    ]
    .into_iter()
    .enumerate()
    {
        src.put_pixel(x as u32, 0, Rgba(color));
    }
    let key = Target(4);
    let image = Frame::render(key, &src);
    assert_eq!(&image.0[..8], &[0, 248, 224, 7, 31, 0, 0, 0]);
    assert_eq!(
        &image.preview()[..12],
        &[255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0]
    );
    let mut screens = Screens::default();
    assert!(screens.set(Target::PANEL, Some(image.clone())).is_err());
    screens.set(key, Some(image))?;
    let json = serde_json::to_string(&screens)?;
    let restored: Screens = serde_json::from_str(&json)?;
    assert_eq!(screens, restored);
    let mut raw = serde_json::to_value(screens)?;
    raw[0] = raw[4].take();
    assert!(serde_json::from_value::<Screens>(raw).is_err());
    assert!(serde_json::from_str::<Screens>("[null]").is_err());
    Ok(())
}
