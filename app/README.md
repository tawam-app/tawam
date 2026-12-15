# Tawam app

Flutter app for Android, Linux and Windows. See the [root README](../README.md) for how to build.

- `lib/`: Dart UI
- `lib/src/rust/`: generated bindings (don't edit; run `just gen`)
- `rust/`: `tawam_bridge`, the Rust API Dart calls. Keep it thin; logic goes in `../core`
- `rust_builder/`: Cargokit glue that compiles `rust/` during the Flutter build
