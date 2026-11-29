#!/usr/bin/env bash
# Build the Linux release binary and create the two files that
# .github/workflows/release.yml uploads: the binary and SHA256SUMS.
#
# Usage: ./scripts/package-release.sh [--no-build]
set -euo pipefail

cd "$(dirname "$0")/.."

if [[ "${1:-}" != "--no-build" ]]; then
  cargo build --release --features firmware-updater
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)"
mkdir -p dist
cp target/release/opengear "dist/opengear-x86_64-unknown-linux-gnu"
(
  cd dist
  sha256sum opengear-x86_64-unknown-linux-gnu > SHA256SUMS
  cat SHA256SUMS
)

echo
echo "Release assets ready in dist/ for OpenGear ${version}."
echo "Publish with: git tag v${version} && git push origin v${version}"
