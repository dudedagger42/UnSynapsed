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
```

To test only the part you are changing, name its crate, such as `cargo test -p unsynapsed-engine`. The [crate list](docs/guide.md#building) shows what is where.

The engine skips some hardware access and delays in tests. Check `any(test, feature = "test-support")` rather than `test` alone, because tests in other crates use the engine too. Only enable that feature under `[dev-dependencies]`.

For hardware support, start with the [catalog audit](docs/catalog-audit.md) and [device implementation guide](docs/adding-a-mouse.md). Test with simulated replies first. Before a live write, back up your settings and check how to restore them. Read the original value, verify the change, restore the original and read it again.

For changes to the optional Windows accessory driver, follow `drivers/windows/README.md` in the source tree. The desktop build and its tests do not require the Windows Driver Kit.

Some devices can only acknowledge receipt. For those commands, document the missing readback and any manual recovery steps. Report the result as acknowledged unless you independently verified the change.

## Open a pull request

Describe the change, how you tested it, and what remains unverified. Distinguish simulated results from physical device tests. Include a screenshot for visible UI changes.

Keep private captures, vendor software, signing keys, and generated builds out of commits. Contributions use the project's [MIT license](LICENSE).

Maintainers can find the signing and verification steps in [Preparing a release](docs/releasing.md).
