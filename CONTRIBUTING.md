# Contributing to Tawam

Thanks for your interest! The best ways to help are to try the latest release, report bugs, and
pick up issues labelled `good first issue`.

## Principles

- **Reliability over features.** A feature that sometimes disconnects is worse than no feature.
- **Local-first and private.** No cloud dependency for local use; never log message contents.
- **Small, focused PRs.** One change per PR, with tests where it makes sense.

## Development setup

See the "Building" section of the [README](README.md). In short:

```bash
./scripts/bootstrap.sh
.tools/bin/just test
```

## Before opening a PR

- `just fmt` and `just lint` pass (rustfmt, clippy, `flutter analyze`)
- `just test` passes
- If you changed the Rust API in `app/rust/src/api/`, run `just gen` and commit the
  regenerated bindings
- If you changed `Cargo.lock`, run `just licenses` and commit the regenerated
  `app/assets/licenses/rust.txt` (`just ci` fails otherwise)
- No signing keys or passwords in the diff (`*.jks`, `*.keystore`, `key.properties`). They live
  outside the repo, on the maintainer's machine, and never on GitHub; see [docs/releasing.md](docs/releasing.md)

## Where things go

- Protocol, crypto, transport, discovery → `core/` (pure Rust, unit-testable without Flutter)
- Functions Dart needs to call → `app/rust/src/api/` (keep it thin; logic belongs in `core/`)
- Android-only platform features → Kotlin in `app/android/`
- UI → Dart in `app/lib/`

## Commit messages

Short imperative subject (`Add heartbeat to transport`), optional body explaining *why*.

## Code of conduct

Participation is governed by our [Code of Conduct](CODE_OF_CONDUCT.md).
