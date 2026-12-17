#!/bin/sh
# Build Encore as a sandboxed Matte app into a local OCI layout, signed
# with a development key, to install on a box or in QEMU without a
# registry (`matte-appctl install oci:<out>:<version> --repo <file>`).
# Releases go to ghcr.io from CI instead (.github/workflows/release.yml).
#
# Usage: tools/oci.sh <matte> <libs> <key.pem> <out> [reference]
#   <matte>      a Matte checkout: its matte-appctl packs and signs
#   <libs>       as tools/payload.sh takes them
#   <key.pem>    from `matte-appctl keygen`
#   [reference]  ghcr.io/ghadisaab/encore by default
set -eu
cd "$(dirname "$0")/.."
[ $# -ge 4 ] || { sed -n '2,/^set/s/^# \{0,1\}//p' "$0" | sed '$d'; exit 2; }
matte=$(cd "$1" && pwd); libs=$2; key=$3; out=$4
reference=${5:-ghcr.io/ghadisaab/encore}
version=$(tools/version.sh)
arch=$(tools/payload.sh "$libs" | sed -n 's|^dist/payload-\(.*\)\.tar\.zst .*|\1|p')
rm -rf "$out"
cargo run -q --manifest-path "$matte/src/Cargo.toml" -p matte-appctl -- \
    pack "dist/manifest-$arch.json" "dist/payload-$arch" "$out" --tag "$version" --key "$key" \
    --reference "$reference" --banner encore-tile.png
echo "$out: $reference:$version"
