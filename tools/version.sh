#!/bin/sh
# Print the app's version, after checking that Cargo.toml, app.toml and
# manifest.json agree (and, given a tag such as v0.2.0, that the tag does
# too).
set -eu
cd "$(dirname "$0")/.."
cargo=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
manifest=$(sed -n 's/^version = "\(.*\)"/\1/p' app.toml | head -n1)
if [ "$cargo" != "$manifest" ]; then
    echo "version mismatch: Cargo.toml says $cargo, app.toml says $manifest" >&2
    exit 1
fi
oci=$(sed -n 's/^ *"version": "\(.*\)",$/\1/p' manifest.json | head -n1)
if [ "$cargo" != "$oci" ]; then
    echo "version mismatch: Cargo.toml says $cargo, manifest.json says $oci" >&2
    exit 1
fi
if [ $# -gt 0 ] && [ "${1#v}" != "$cargo" ]; then
    echo "version mismatch: tag $1, Cargo.toml and app.toml say $cargo" >&2
    exit 1
fi
echo "$cargo"
