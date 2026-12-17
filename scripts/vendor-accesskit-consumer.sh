#!/usr/bin/env bash
# Re-makes vendor/accesskit_consumer: the accesskit_consumer crate exactly as published on crates.io
# at <version>. The root Cargo.toml patches `accesskit_consumer` by name to this copy, so every
# AccessKit adapter uses it; apps that build Rune add the same `[patch.crates-io]` line. Run it when
# AccessKit is bumped, then build. If the copy is no longer needed, delete vendor/accesskit_consumer
# and its `[patch.crates-io]` line.
# Usage: scripts/vendor-accesskit-consumer.sh <version>     e.g. scripts/vendor-accesskit-consumer.sh 0.39.3
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
version="${1:?usage: scripts/vendor-accesskit-consumer.sh <version>}"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
curl -fsSL "https://static.crates.io/crates/accesskit_consumer/accesskit_consumer-$version.crate" -o "$tmp/crate.tar.gz"
tar -xzf "$tmp/crate.tar.gz" -C "$tmp"
rm -rf vendor/accesskit_consumer
mv "$tmp/accesskit_consumer-$version" vendor/accesskit_consumer
echo "vendor/accesskit_consumer: accesskit_consumer $version"
