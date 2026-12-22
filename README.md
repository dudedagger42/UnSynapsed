<p align="center">
  <img src="assets/sidewinder.png" alt="UnSynapsed Sidewinder logo" width="96" height="96">
</p>
<h1 align="center">UnSynapsed</h1>

UnSynapsed is an open-source alternative to Razer Synapse for **Windows, macOS, and Linux**. Configure your devices, manage profiles, and edit macros from a single desktop app written in Rust.

**Your profiles and macros stay on your computer.** UnSynapsed works offline, requires no account, and collects no telemetry.

Full parity still needs work, particularly physical hardware validation, native macOS and Linux testing, legacy imports, duplicate handling and some driver-dependent Windows remaps.

## What you can do

- **Customize controls.** Remap buttons, assign shortcuts, and set up a second layer with HyperShift.
- **Build macros.** Record keystrokes and clicks, drag actions to reorder them, fine-tune delays, and add loops or call another macro.
- **Tune performance.** Set DPI stages, adjust scrolling, and switch polling rates when a game runs in full screen.
- **Manage lighting and power.** Choose effects, [let compatible games control RGB](docs/guide.md#game-lighting), and set brightness, sleep and low-battery thresholds.

Search the [device catalog](https://remesis.github.io/UnSynapsed/) by model or USB ID to see what works on your operating system. You can also check **Devices & Modules** in the app or [explore lighting, audio and cooling controls](docs/controls.md).

## Get started

### Download a signed build

The easiest setup is to grab a portable archive from the [latest release](https://github.com/remesis/UnSynapsed/releases/latest).

1. Choose the `UnSynapsed-` archive for your system and processor. Use the Windows `.zip` or the Linux or macOS `.tar.gz`. Skip the **Source code** downloads.
2. [Verify the download](docs/guide.md#verify-a-download) and extract the archive.
3. Open `UnSynapsed.exe` on Windows or run `./UnSynapsed` on Linux and macOS.

Each archive and standalone binary has a detached Ed25519 signature. The app checks for updates only when you ask.

### Build from source

Install [Rust and the tools for your platform](docs/guide.md#building), then build and launch the app from the repository root.

```sh
cargo run --release --locked --target-dir ../UnSynapsed-work/target
```

## Moving from Synapse

On first launch, choose **Device profiles**, **Macros**, or both. UnSynapsed imports supported Synapse 4 profiles and macros and preserves their names when available.

Choose **Review import** to see what will be added or skipped. Importing saves a local copy and leaves your original files and device settings unchanged. [Check your migration](docs/guide.md#first-launch) before removing Synapse.

Prefer to start fresh? Choose **Skip for now**. You can return to the importer anytime under **Settings → UnSynapsed → Open setup**.

---

[User guide](docs/guide.md) · [Device compatibility](docs/catalog-audit.md) · [Contributing](CONTRIBUTING.md) · [MIT license](LICENSE)

UnSynapsed is an independent project unaffiliated with Razer.
