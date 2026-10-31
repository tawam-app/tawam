# Fuzzing

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets for the parsers in `tawam-core`
that read what another device, the user or a damaged file hands them. None may panic. Some also
check a property, noted below.

| Target | Input | Also checks |
| --- | --- | --- |
| `frame` | Bytes on the control stream | Every decoded `Envelope` encodes and decodes back to itself |
| `invite` | A scanned pairing QR code | Anything that parses survives `to_uri` unchanged |
| `code_pairing` | A hostile phone's SPAKE2 message and confirmation tag | The tag never verifies |
| `typed_input` | A typed pairing code, desktop address, device ID | Codes come out as 6 ASCII digits |
| `certificate` | The certificate a peer presents in the TLS handshake | |
| `stored_files` | Damaged trust store, identity and outbox files | |

## Running

Needs a nightly toolchain and cargo-fuzz (one-time):

```bash
rustup toolchain install nightly --profile minimal
```

```bash
cargo install cargo-fuzz
```

Then, from the repository root, fuzz every target for 30 s (the same as CI), or one for longer:

```bash
scripts/fuzz.sh
```

```bash
scripts/fuzz.sh 600 frame
```

Runs start from `seeds/<target>/` (committed, hand-made valid inputs) and grow
`corpus/<target>/` (local, git-ignored). A crash is saved in `artifacts/<target>/`; reproduce it
with `cargo +nightly fuzz run <target> artifacts/<target>/<file>`, fix it, and add a regression
unit test in `core/` with the same input. CI pins the nightly (`FUZZ_TOOLCHAIN` in
`.github/workflows/ci.yml`) and uploads crashes as the `fuzz-crashes` artifact.

New parser or message handler? Add a target here, a seed, and a row above.
