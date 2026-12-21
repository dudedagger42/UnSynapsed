# Test plan: BlackWidow V4 Tenkeyless HyperSpeed

Paste everything below the line to the agent on the PC that has the keyboard.

---

You are testing UnSynapsed, an open-source Razer device app, with a Razer BlackWidow V4 Tenkeyless HyperSpeed keyboard plugged into this PC. Follow these steps in order. Do not skip ahead, and do not send any device command that this plan doesn't list. If a "Stop if" condition happens, stop and report.

## Background

| Connection | USB ID | Control interface | Address byte |
|---|---|---|---|
| USB cable | 1532:02D7 | MI_03 | 0x1F |
| HyperSpeed dongle | 1532:02D5 | MI_02 | 0x9F |
| Bluetooth | 02D6 | not supported, skip | - |

The owner copied a built `UnSynapsed.exe` to this PC. If he didn't, download `UnSynapsed-Windows-x64.zip` from https://github.com/remesis/UnSynapsed/releases/latest, extract it, and use the `UnSynapsed.exe` inside.

## 0. Setup

1. Exit Razer Synapse from the tray if it is running. Don't uninstall it. Close UnSynapsed if it is open, including the tray icon. The command-line checks refuse to run while the app is open.
2. Connect the keyboard by USB cable. Take a phone photo of the keyboard lighting as it is now, so it can be restored later.
3. In PowerShell, replace the path on the first line and run:

```powershell
$exe = 'C:\PATH\TO\UnSynapsed.exe'
$out = "$env:USERPROFILE\Desktop\bw-test"; New-Item -ItemType Directory -Force $out | Out-Null
function Invoke-Uns([string]$name, [string[]]$a) {
  $p = Start-Process -FilePath $exe -ArgumentList $a -Wait -NoNewWindow -PassThru `
    -RedirectStandardOutput "$out\$name.out.txt" -RedirectStandardError "$out\$name.err.txt"
  "== $name (exit $($p.ExitCode))"; Get-Content "$out\$name.out.txt", "$out\$name.err.txt"
}
(Get-Item $exe).VersionInfo.FileVersion; Get-FileHash $exe
```

## 1. Read-only checks, USB cable

These commands only read from the keyboard.

```powershell
Invoke-Uns inventory   @('--inventory')
Invoke-Uns check-02D7  @('--check-device','02D7')
Invoke-Uns read-02D7   @('--read-controls','02D7')
Invoke-Uns read-02D7-b @('--read-controls','02D7')
```

What to expect:
- `--inventory` lists `USB 1532:02D7 BlackWidow V4 Tenkeyless Hyperspeed`, then one line per HID collection (`1532:02D7 interface N usage XXXX:XXXX`).
- `--check-device 02D7` stops with `For BlackWidow V4 Tenkeyless Hyperspeed use --read-controls 02D7`. That's expected.
- `--read-controls 02D7` prints one `label  value` line per control: Backlight brightness, Live backlight brightness, Backlight effect, polling rate, Battery, Keyswitch optimization, gaming mode and the dim and sleep timers. The second run should print the same values.

## 2. Read-only checks, HyperSpeed dongle (skip if there is no dongle)

Unplug the cable, plug in the dongle, switch the keyboard to 2.4 GHz and press a key to wake it.

```powershell
Invoke-Uns inventory-dongle @('--inventory')
Invoke-Uns read-02D5        @('--read-controls','02D5')
```

Then plug the cable back in for section 3.

## Stop if

- The output says `Multiple matching interfaces`, `No matching USB control interface` or `Unable to open HID device`.
- Any read returns `Timeout`, `No response`, a status error or `Device did not confirm`. A single control showing an error is fine. Report it and continue only if most controls read.
- `--read-controls` exits with `No controls returned valid values`.
- The keyboard lighting changes, flickers, or the keyboard stops typing during sections 1 and 2. Those commands should change nothing.
- In section 3, the app shows an error after a change, or the keyboard does something other than what you set.

If a stop condition happens, unplug and replug the keyboard, then send the report.

## 3. GUI write tests, USB cable only

Run each step once. Don't retry a failed step.

1. Start `UnSynapsed.exe`. Open the BlackWidow V4 Tenkeyless HyperSpeed page and choose **Read controls**.
2. **Static colour.** Set **Backlight effect** to Static with pure red (#FF0000). Check that the whole keyboard turns red.
3. **Brightness.** Set **Backlight brightness** to about 50%. Check that the keys dim.
4. **Per-key frame.** Open **Gamer Room** and select the connected keyboard. Note which layout the canvas shows (ANSI, ISO or JIS) and whether it matches the physical keycaps. Choose **New timeline**, then **Add Effect** (Static). Select only these keys on the canvas and colour them green: Esc, F9, F12, Insert, Delete, Up arrow, Right Alt, Fn, Right Ctrl, Left Shift, Caps Lock and Enter. If the map shows round media or roller cells above Insert, Home and Page Up, also select those. Start hardware playback. For every selected key, write down whether it lights green, stays dark, or lights a different key. Choose **Stop**.
5. Exit the app completely, including the tray icon.
6. Read the values back:

```powershell
Invoke-Uns read-after @('--read-controls','02D7')
```

The brightness lines should show about 50%, and the backlight effect should show Static #FF0000 or Custom lighting (mode 8) if the per-key frame is still active.

7. Restore the keyboard's normal lighting, using Synapse if needed.

## What to send back

1. Zip `$out` (`Desktop\bw-test`) and send it, or paste every `.out.txt` and `.err.txt` in full.
2. The exe version and SHA-256 hash from setup, the keyboard's layout (ANSI, ISO or JIS), and whether the dongle was tested.
3. For section 3, a pass or fail for each of steps 2, 3 and 4, plus the per-key table from step 4 (key, then lit, dark or wrong key).
4. Any stop condition that happened, with the exact message text.

Send it by opening an issue at https://github.com/dudedagger42/UnSynapsed/issues titled `BlackWidow V4 TKL test results`, with the pasted outputs (remove serial numbers and usernames). If `gh` isn't signed in on this PC, save everything to `Desktop\bw-test` and tell the owner to bring the zip home.
