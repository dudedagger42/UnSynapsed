# Switchblade keys and LCD

The **Blade Pro (2014)** (`1532:0116`) and **DeathStalker Ultimate** (`1532:0114`) have ten LCD keys and a display beneath the trackpad. Support is experimental. The implementation has been checked against published USB descriptors and simulated reports. Both devices still need hands-on verification.

## Assign a key

Close other Switchblade software. Open the device in UnSynapsed, select a local profile and choose a key under **Customize**. Keys 1–5 are on the lower row and 6–10 are on top. Save a shortcut, mouse action, media key or macro. Keep UnSynapsed running for playback. The key listener uses the separate dynamic-key reports on interface 1. It leaves the regular keyboard and pointer alone.

## Show a picture

1. Open **Display**. Select a key or the trackpad.
2. Choose a local PNG, JPEG or BMP up to 4 MiB and 1,024 pixels per side. The preview fits it onto black and preserves its proportions. Keys use 115 × 115 pixels each. The trackpad uses 800 × 480.
3. Select **Show image** for that screen or **Show all** for every saved image in the current profile. Screens without images stay as they are.

**Remove image** removes the local copy. **Blank this screen** sends black and keeps the saved picture. Changing profiles changes the preview. Send the new pictures explicitly. There is no USB command here to read the previous pictures back. Keep originals if you want to restore them. A successful transfer confirms the USB byte count. Check the screen itself for the result.

This controls static images. The trackpad stays in pointer mode. Legacy Synapse 2 applets and touchscreen gestures are outside this editor.

## Check access

Exit UnSynapsed from the tray first. Run `UnSynapsed --read-controls 0116` for the Blade or `UnSynapsed --read-controls 0114` for the keyboard. In PowerShell, use `.\UnSynapsed.exe --read-controls 0116 | Out-String`. The two access checks are independent. Neither reads keystrokes or sends a picture.

- **Windows** needs WinUSB on the vendor display interface (`MI_03`) for pictures. The key listener uses regular HID access. Never replace the driver for the whole composite device or its keyboard, mouse or key interfaces. UnSynapsed does not install or detach drivers.
- **Linux** needs access to HID interface 1 for keys and the USB device node for pictures. In the [Linux permission steps](guide.md#linux-device-permissions) use [`devices/72-unsynapsed-switchblade.rules`](../devices/72-unsynapsed-switchblade.rules) in place of the general rules file. For keys alone, omit the line starting with `SUBSYSTEM=="usb"`. It grants the active desktop user access to the entire USB device. For a built-in Blade keyboard, restart the laptop after installing the rules.
- **macOS** needs access to the HID and USB interfaces. Close other apps that hold them. Local playback may also require Accessibility permission.

If a transfer fails, UnSynapsed stops immediately. Check which images appeared before sending anything else. To report a problem, include your OS, the USB product ID and the two access results. Omit serial numbers and your personal key assignments.

## Protocol evidence

The [2014 Blade Pro manual](https://dl.razerzone.com/master-guides/Blade172014/Blade172014OMG-ENG.pdf) and [Razer Switchblade SDK 2.0.2 (ZIP)](https://assets.razerzone.com/eeimages/sbui/Razer_SwitchbladeSDK_v2.0.2.zip) describe the hardware and screen sizes. The [Blade Pro system record](https://github.com/linuxhw/Dmesg/blob/3fcac0f464edd779cf25bb1664ebdb8f36592226/Desktop/Razer/Blade/Blade%20Pro/F24328C5D2EB/UBUNTU-18.04/5.3.0-45-GENERIC/X86_64/59E3B4E987) matches [the 0116 USB layout](https://github.com/linuxhw/LsUSB/blob/3b1ee387e93df2a09ebc82df7a3cd0b2298a5265/Desktop/Razer/Blade/Blade%20Pro/F24328C5D2EB/UBUNTU-18.04/5.3.0-45-GENERIC/X86_64/59E3B4E987). The [0114 descriptor](https://github.com/linuxhw/LsUSB/blob/3b1ee387e93df2a09ebc82df7a3cd0b2298a5265/Desktop/Medion/MS/MS-7616/41CE72247EFE/UBUNTU-20.04/5.11.0-27-GENERIC/X86_64/CBD20C24D8) has the same dedicated display interface.

The [Blade USB definitions](https://github.com/FxChiP/rzswitchblade/blob/master/src/rzswitchblade.h) identify the two display endpoints for `0116`. Razer's SDK covers both products and specifies the same image sizes. The [DeathStalker capture](https://github.com/mironoprea/switchblade-reborn/blob/571759e9ba1d3d09ef8a669eaa1bfce29a10c8bb/PROTOCOL.md) supplies the exact key rectangles and report codes. Those details still need confirmation on a physical Blade.

Before sending a picture, UnSynapsed checks that the same USB device is still connected. Interface 3 must expose vendor class `FF/F0/00` and two 512-byte bulk OUT endpoints. No HID interface is claimed for drawing.
