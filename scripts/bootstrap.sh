#!/usr/bin/env bash
# Installs the project-local tools Tawam needs into .tools/bin.
set -euo pipefail

cd "$(dirname "$0")/.."

FRB_VERSION="2.13.0"
JUST_VERSION="1.59.0"
CARGO_ABOUT_VERSION="0.9.3"

cargo install --locked --root .tools \
  "flutter_rust_bridge_codegen@${FRB_VERSION}" \
  "just@${JUST_VERSION}"
# The cli feature holds the binary.
cargo install --locked --root .tools --features cli "cargo-about@${CARGO_ABOUT_VERSION}"

echo
git config core.hooksPath .githooks
echo "Tools installed in .tools/bin and git hooks enabled. Run: .tools/bin/just"
