# Device files (proposal)

One readable file per device, such as [the Blade 16](../devices/models/blade-16-2023.toml). It brings together what is now spread over several tables, so that adding or fixing a device will mostly mean editing one file.

- **Protocol code stays shared.** Commands and their checks remain in Rust, used by all devices. A file only picks a protocol and fills in its values.
- **Each connection can differ.** One file covers cable, receiver, docks and Bluetooth. A feature can be missing, have another status or use other settings on each. The [Basilisk V3 Pro](../devices/models/basilisk-v3-pro.toml) polls at 1000 Hz with the cable or its own receiver, and at 4000 Hz or more over a dock.

**The app doesn't use these files yet.** It still reads the tables in [`devices/`](../devices). For now, four files show the format, and tests check that they say exactly what the tables say. Until the app switches over, change the table and the file together.

Some facts about these devices are still only in Rust, such as the Blade's charge limit, or the 1000 Hz limit of a dock that two devices share. The files don't show those yet.

## Rules

- **A file chooses, the code does.** It holds the values a protocol needs, such as a mode number, and has no field for a command. A device that needs a new protocol needs code first.
- **Unknown words are errors.** A misspelled field, protocol or light fails the tests. Other text, such as a stored action, is compared with the tables.
- **Files are part of the build.** They will be checked and built into the app. Editing a file next to an installed app changes nothing.
- **One file per model**, with all its connections. File names are for people. The model ID is what counts.

## Sections

| Section | Holds |
| --- | --- |
| Top | `format` version, `model` ID, `name` and `kind` |
| `[connections]` | `built_in`, `cable`, `receiver`, `dock`, `hyperflux` or `bluetooth`, see below |
| `[features]` | Mouse, keyboard and power controls that the device has |
| `[lighting]` | `chroma` for colors and effects, `brightness`, `logo`, `map` for single LEDs or zones, and `windows_lighting` if Windows can take over. `layouts` are keyboard layout numbers. |
| `[memory]` | Onboard profiles: protocol, number of profiles, and what can be stored. `rz25` is the code's name for the common Razer protocol. `source` says where the facts came from, `mw` being Razer's own device manifests. |
| `[cooling]` | Laptop performance modes, on which power they work, whether they offer a fan speed (`set_rpm`) or CPU and GPU levels (`set_levels`), and reference fan speeds |
| `[quirks]` | Named exceptions that the code knows, such as the Max Fan switch of some Blades |
| `[[tests]]` | Who tried what, on which connection, and what happened |

IDs are hexadecimal text, as in the tables. The `transaction_id` is a number in each Razer report that says which part of the device answers. Features use the one of their connection unless they name another. `memory` always names its own. Some features, such as Gaming Mode, have a fixed one in the code, so they have no such field. Where Windows numbers interfaces differently, write `interface = { windows = 2, other = 1 }`.

## Connections

| Name | Meaning |
| --- | --- |
| `built_in` | A laptop's own keyboard and system controls |
| `cable`, `receiver` | The device's cable, and the receiver that comes with it |
| `dock` | Another Razer dock or receiver that the device can pair with. `through` lists their product IDs. |
| `hyperflux` | The HyperFlux V2 mat, which has other limits than the docks |
| `bluetooth` | Bluetooth |

Each has the `id` that the device uses there. With an `interface` it can be controlled, without one it is only identified. A dock has its own interface, so `dock` and `hyperflux` don't name one.

**A value can be the same everywhere or given for each connection**, for example `max = 30000` or `max = { cable = 1000, receiver = 1000, dock = 4000, hyperflux = 1000 }`. This works for `status`, `protocol`, `max`, `lights` and `transaction_id`. The tests fail if a needed connection is missing, or if one is named that doesn't have the feature. Profile polling has no `max`. Only a `transaction_id` can be left out, and then the connection's own one is used. LED layouts, memory and cooling describe the device itself, so apart from their status they have one value.

A feature that one connection doesn't have gets the status `none` there:

```toml
[lighting.windows_lighting]
status = { cable = "known", receiver = "known", dock = "none", hyperflux = "none" }
```

`newer_firmware` gives a higher polling rate `from` a firmware version of the device.

## Status

Every feature has one for each connection:

| Status | Meaning | In the app, later |
| --- | --- | --- |
| `confirmed` | Someone saw it work on this model and connection. | Works normally |
| `known` | A real source documents it for this model. Nobody has shown that it works. | Works, labeled "not tested yet" |
| `broken` | Someone saw it fail on this model and connection. | Labeled as not working |
| `guess` | Assumed from a similar device. | Labeled as unsupported, never sent |
| `none` | This connection doesn't have the feature. | Not shown |

A test record names the features it `covers`, the `connection`, the person (`by`), the `app`, its `os`, the `date`, and `how` they checked. Add the `firmware` version if you know it. The `result` is one of:

- `works`: they used it and saw or read back the result.
- `reads`: they only read it. That doesn't confirm that it can be changed.
- `fails`: it didn't work.

A test with another app counts if that app does the same as this file says. If it did something else, say what in `differs`. The record is then a hint for the next person and doesn't change the status.

The tests check that `confirmed` and `broken` agree with the newest record for that connection. They can't tell `known` from `guess`, so a reviewer has to.

## What stays in shared tables

| Data | Why it isn't in the device file |
| --- | --- |
| LED positions (`leds.tsv`) | Generated numbers, up to 14 KB for one of these keyboards. Several models share maps. The file lists the layouts it has. |
| Key positions (`layouts.json`) | Generated, 11 to 16 KB per keyboard |
| Default assignments (`defaults.tsv`) | Shared by groups of models. Copying them out would turn 55 KB into about 260 KB. |
| Settings pages (`panels.json`) | Describes the interface, not the protocol |
| Fan curves (`fan-curves.tsv`) | None of these four devices has one |

The code finds these by model ID.
