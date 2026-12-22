# Contributing to UnSynapsed

You can help by reporting a bug, testing a device, improving the docs, or sending a pull request.

## Report a bug

Search [existing issues](https://github.com/remesis/UnSynapsed/issues) first. Include the app version, operating system, steps to reproduce, and what you expected to happen. For device issues, include the model, firmware version if known, and how it connects.

Remove serial numbers, usernames, and personal paths from screenshots and logs. A short example with made-up inputs is more useful than a private macro library.

## Make a change

Follow the [build instructions](docs/guide.md#building). Keep changes focused, preserve offline use, and add a regression test for any bug you fix.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo check --locked --config profile.dev.package.unsynapsed.debug-assertions=false
```

For a faster edit cycle, name the [crate](docs/guide.md#building) you are changing, for example `cargo test --locked -p unsynapsed-engine`.

The final check exercises the release guard against shipping test-only hardware behavior. Only enable `test-support` under `[dev-dependencies]`. Dependencies do not inherit the caller's `cfg(test)`, so use `unsynapsed_engine::TEST_SUPPORT` for hardware guards (`crate::TEST_SUPPORT` inside the engine).

For hardware support, start with the [catalog audit](docs/catalog-audit.md) and [device implementation guide](docs/adding-a-mouse.md). Test with simulated replies first. Before a live write, back up your settings and check how to restore them. Read the original value, verify the change, restore the original and read it again.

For changes to the optional Windows accessory driver, follow `drivers/windows/README.md` in the source tree. The desktop build and its tests do not require the Windows Driver Kit.

Some devices can only acknowledge receipt. For those commands, document the missing readback and any manual recovery steps. Report the result as acknowledged unless you independently verified the change.

## Open a pull request

Describe the change, how you tested it, and what remains unverified. Distinguish simulated results from physical device tests. Include a screenshot for visible UI changes.

Keep private captures, vendor software, signing keys, and generated builds out of commits. Contributions use the project's [MIT license](LICENSE).

Maintainers can find the signing and verification steps in [Preparing a release](docs/releasing.md).
