# Vendored GPUI patches

`gpui` 0.3.0 and `gpui-macros` 0.3.0 currently use Rust library features that are
not available on the stable toolchain used by this project:

- `std::mem::DropGuard` (unstable `drop_guard`)
- `str::trim_prefix` (unstable `trim_prefix_suffix`)

The copies here are unmodified except for those two spots:

- `vendor/gpui/src/app.rs`: a local stable-Rust `DropGuard` replacement.
- `vendor/gpui-macros/src/derive_inspector_reflection.rs`: replaced
  `trim_prefix(' ')` with `strip_prefix(' ').unwrap_or(&line)`.
- `vendor/gpui_platform_linux/src/linux/platform.rs`: replaced
  `trim_prefix("0x")` with `strip_prefix("0x").unwrap_or(content)`.

Both crates are licensed Apache-2.0; their original license files are kept in
the vendored directories. Re-check these patches when upgrading GPUI.
