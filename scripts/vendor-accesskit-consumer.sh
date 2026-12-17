#!/usr/bin/env bash
# Re-makes vendor/accesskit_consumer: the accesskit_consumer crate exactly as published on crates.io
# at <version>, plus vendor/accesskit_consumer.patch (`common_filter` finds which ancestors are hidden
# in one walk to the root, where it walked to the root again at each level of its recursion and for
# each ancestor `filtered_parent` visited; same results, checked against the published filter by a
# test in the patch). The root Cargo.toml patches `accesskit_consumer` by name to this copy, so every
# AccessKit adapter uses it; apps that build Rune add the same `[patch.crates-io]` line. Run it when
# AccessKit is bumped, then build: a patch that no longer applies fails here, and the change goes
# back in by hand. If upstream AccessKit takes the change, delete vendor/accesskit_consumer and its
# `[patch.crates-io]` line.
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
git apply --directory=vendor/accesskit_consumer vendor/accesskit_consumer.patch
echo "vendor/accesskit_consumer: accesskit_consumer $version + vendor/accesskit_consumer.patch"
