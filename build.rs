use std::{env, fs, path::PathBuf};

// An MSVC .res file starts with an empty record. Each subsequent record has
// a 32-byte header with numeric type/name, neutral language and padded data.
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    let flags = if kind == 0 { 0 } else { 0x1030 };
    for word in [0xffff, kind, 0xffff, id, 0, 0, flags, 0, 0, 0, 0, 0] {
        out.extend(word.to_le_bytes());
    }
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Keep the portable executable small enough for older updaters. The
    // original JSON remains available to catalog tools and contributors.
    // The engine packs its own tables in crates/engine/build.rs.
    let source = "assets/devices/keys.json";
    println!("cargo:rerun-if-changed={source}");
    let packed = snap::raw::Encoder::new()
        .compress_vec(&fs::read(source).unwrap())
        .unwrap();
    fs::write(out.join("keys.json.snap"), packed).unwrap();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        // rfd links this macOS 11 framework for save dialogs. Our open and
        // folder panels don't use it. Keep it optional on older Intel Macs.
        if env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
            println!("cargo:rustc-link-arg=-Wl,-weak_framework,UniformTypeIdentifiers");
        }
        let plist = out.join("capture.plist");
        fs::write(&plist,r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>NSBluetoothAlwaysUsageDescription</key>
<string>Read and customize supported connected accessories when you scan paired Bluetooth devices.</string>
<key>NSBluetoothPeripheralUsageDescription</key>
<string>Access the selected Bluetooth accessory when you scan paired devices.</string>
<key>NSMicrophoneUsageDescription</key>
<string>Hear the selected headset microphone only while Mic Preview is active.</string>
<key>NSAudioCaptureUsageDescription</key>
<string>Use playback audio only while a speaker mix or display visualizer is running.</string>
<key>NSAppleEventsUsageDescription</key>
<string>Read the current Music track and artist when you enable media information on a display.</string>
</dict></plist>"#).unwrap();
        // Keep the permission description with the standalone binary.
        for flag in ["-sectcreate", "__TEXT", "__info_plist"] {
            println!("cargo:rustc-link-arg=-Wl,{flag}");
        }
        println!("cargo:rustc-link-arg=-Wl,{}", plist.display());
    }
    println!("cargo:rerun-if-changed=assets/sidewinder.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows")
        || env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc")
    {
        return;
    }
    let ico = include_bytes!("assets/sidewinder.ico");
    assert_eq!(&ico[..4], &[0, 0, 1, 0]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut res = vec![];
    resource(&mut res, 0, 0, &[]);
    // RT_GROUP_ICON uses the ICO directory with resource IDs in place of offsets.
    let mut group = ico[..6].to_vec();
    for (n, entry) in ico[6..6 + count * 16].chunks_exact(16).enumerate() {
        let id = (n + 1) as u16;
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        resource(&mut res, 3, id, &ico[start..start + size]); // RT_ICON
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut res, 14, 1, &group);
    let path = out.join("sidewinder.res");
    fs::write(&path, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
