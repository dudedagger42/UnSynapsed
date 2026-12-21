# UnSynapsed: instructions for agents

UnSynapsed is an offline, open-source alternative to Razer Synapse for Windows, macOS and Linux, written in Rust with egui. It talks to real hardware, so a wrong command can change a device in ways the user cannot see or undo.

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. For device work, also read [Adding a mouse](docs/adding-a-mouse.md) and the [catalog audit](docs/catalog-audit.md). This file covers what agents most often get wrong.

## Hardware safety

This outranks feature work.

- **Never send a guessed command.** Every report needs evidence for that model and that connection. A matching name, layout, panel field or sibling product ID is not evidence.
- **Ask the device's owner before any live write.** Being asked to fix a bug is not permission to write to their hardware. Say exactly what you will send and how to restore the previous state.
- **Read, write, verify, restore.** Read the original value, change it, read it back, restore it, then read it again. An acknowledgement alone does not prove success.
- **Where there is no readback, say so.** Report the result as acknowledged and document the manual recovery.
- **Don't replay a failed write.** Only GETs may be reissued after a timeout. Read the state again first.
- **Preserve shared bits.** When one register holds several settings, read the whole byte and change only the bit you own.
- **Stay inside firmware limits** for fans, power, battery and polling. Don't add a way around them.
- **Don't launch the desktop app just to look at it** on a machine with devices attached. Automation the user has turned on can write to them. Use the diagnostics below.

### Diagnostics

These don't change device settings. Close the app before a check that opens a device. The [full table](docs/guide.md#diagnostics) covers the rest.

| Command | Use |
| --- | --- |
| `--audit-catalog`, `--catalog [FILTER]` | Compiled support for each model. Opens no device. |
| `--inventory` | Connected Razer IDs, interfaces and usages |
| `--read-controls PID` | Current values for one catalog connection |
| `--check-device PID` | A dedicated route. Refuses USB writes. |

The `--import-*` commands change the user's local library. Use the matching `--check-*` command to preview.

In Windows PowerShell, pipe to `Out-String` so the shell waits for the output.

## Where things live

| Path | Contents |
| --- | --- |
| `devices/catalog.tsv` | One row per connection ID: interface, transaction bytes and options |
| `devices/layouts.json`, `devices/panels.json` | Input layouts and settings pages. They describe the interface and never grant hardware access. |
| `devices/onboard.tsv`, `devices/cooling.tsv`, `devices/leds.tsv` | Onboard memory, cooling modes and LED maps. The hardware code relies on these, so treat a new row like a protocol change. |
| `src/catalog.rs`, `src/catalog/` | Catalog controls and their protocols |
| `src/device.rs`, `src/link.rs`, `src/routes.rs` | Dedicated mouse and dock routes, and the USB transport |
| `src/worker.rs` | Runs HID work off the UI thread |
| `src/simulation.rs` | In-memory HID device for tests |
| `src/studio.rs`, `src/studio/` | Layered lighting timeline. No HID or file access. |
| `src/ui.rs`, `src/ui/` | Desktop interface |
| `src/synapse.rs`, `src/synapse/` | Importing local Synapse 4 data |

Module headers (`//!`) state each module's rules. Read them before editing, and keep them true.

## Code

- Return errors with `anyhow`. Use `ensure!` and `.context("…")` with a message the user can act on.
- Treat device replies and imported files as untrusted. Check lengths and ranges, and reject what you don't recognize.
- Keep an unknown value distinct from a default. A failed read must not display as "Off" or "Auto".
- Keep HID, network and file work off the UI thread.
- Changing a panel, tab or field name, or a serialized ID, breaks saved settings unless you migrate them.
- Keep the app offline. No telemetry, accounts, downloaded assets or dependency on Synapse.
- Put platform code behind `cfg`, and check that the other platforms still compile.

## Tests

Run what CI runs, with the Rust version pinned in [ci.yml](.github/workflows/ci.yml). A newer Clippy reports lints that CI does not.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --target-dir ../UnSynapsed-work/target -- -D warnings
cargo test --locked --target-dir ../UnSynapsed-work/target
```

- Add a regression test for every bug fix, in the existing tests for that area.
- Test protocols with simulated replies. Assert the exact bytes sent, and cover short, malformed, mismatched and stale replies.
- Use the bytes a real device returned when you have them, and name the model. Remove serial numbers.
- Tests must never open a real device.

## Pull requests

- Check open issues and pull requests for the same work first.
- Keep to one topic. Leave unrelated formatting and refactoring out.
- Say what changed, how you tested it and **what remains unverified**. Separate simulated results from physical tests, and give the model, connection and operating system for each physical test.
- **For visible UI changes, have a person use the build before you open the pull request,** and include a screenshot. Say who tested it and on which system. Passing tests don't show that an interface feels right.
- Don't claim a device works because the code compiles or the simulator passes.

## Never commit

- Serial numbers, device paths, usernames, key assignments, macros or raw captures
- Vendor software or code copied from it
- Signing keys or build output

Releases are signed offline by the maintainer. Don't change the version, tags or [release key](release/public-key.hex) unless asked.
