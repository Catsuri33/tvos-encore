#!/bin/sh
# Build the release package Matte installs (its App Store unpacks it into
# /data/apps/<id>): a tar.gz holding, at its root,
#
#   app.toml             the manifest (exec = "bin/tvos-encore")
#   bin/tvos-encore      the program, for x86-64 glibc
#   lib/libpulse.so.0    the sound bridge, for Soloist only (pulse-bridge/)
#   encore-tile.png      the banner, Home's tile
#   encore-icon.png      the icon
#   LICENSE
#
# Soloist itself is not in it: Spotify doesn't allow redistributing it, so
# Encore downloads it from Spotify on the TV.
#
# Next to it: its SHA-256, and matte-package.toml, what the App Store reads
# in the latest release (Matte's docs/apps/package.md).
# Usage: tools/package.sh [target-triple]
set -eu
cd "$(dirname "$0")/.."
target=${1:-x86_64-unknown-linux-gnu}
version=$(tools/version.sh)
name="tvos-encore-$version-$(echo "$target" | sed 's/-unknown//')"

cargo build --release --locked --target "$target" --bin tvos-encore
cargo build --release --locked --target "$target" -p pulse-bridge

out="target/$target/release"
# The box has glibc and libgcc_s, nothing more (no fontconfig, no OpenSSL,
# no PulseAudio): refuse a binary that needs another shared library.
for bin in "$out/tvos-encore" "$out/libpulse.so"; do
    extra=$(objdump -p "$bin" | awk '/NEEDED/ { print $2 }' | grep -Ev '^(libc|libm|libgcc_s|ld-linux-x86-64)\.so' || true)
    if [ -n "$extra" ]; then
        echo "$bin needs libraries Matte doesn't ship: $extra" >&2
        exit 1
    fi
done
# The box's loader is /lib64/ld-linux-x86-64.so.2 (a build on NixOS points
# at /nix/store: link with a cross toolchain, e.g. Matte's Buildroot one,
# through CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER).
interp=$(readelf -p .interp "$out/tvos-encore" 2>/dev/null | awk '/ld-linux/ { print $NF }')
if [ "$interp" != "/lib64/ld-linux-x86-64.so.2" ]; then
    echo "$out/tvos-encore asks for the loader $interp, not /lib64/ld-linux-x86-64.so.2" >&2
    exit 1
fi
# Soloist finds the bridge by its soname.
objdump -p "$out/libpulse.so" | grep -q 'SONAME *libpulse.so.0' || { echo "the bridge's soname isn't libpulse.so.0" >&2; exit 1; }

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -D -m 0644 app.toml "$stage/app.toml"
install -D -m 0755 "$out/tvos-encore" "$stage/bin/tvos-encore"
install -D -m 0755 "$out/libpulse.so" "$stage/lib/libpulse.so.0"
install -D -m 0644 encore-tile.png "$stage/encore-tile.png"
install -D -m 0644 encore-icon.png "$stage/encore-icon.png"
install -D -m 0644 LICENSE "$stage/LICENSE"

mkdir -p dist
# Reproducible: fixed order, owner and times.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 \
    -C "$stage" -cf - app.toml bin encore-icon.png encore-tile.png lib LICENSE | gzip -n -9 > "dist/$name.tar.gz"
(cd dist && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")

arch=${target%%-*}
id=$(sed -n 's/^id = "\(.*\)"$/\1/p' app.toml)
cat > dist/matte-package.toml <<PACKAGE
# The package of this release, for Matte's App Store (docs/apps/package.md).
format = 1
id = "$id"
version = "$version"

[[packages]]
arch = "$arch"
file = "$name.tar.gz"
size = $(stat -c %s "dist/$name.tar.gz")
sha256 = "$(cut -d' ' -f1 "dist/$name.tar.gz.sha256")"
PACKAGE
echo "dist/$name.tar.gz"
cat dist/matte-package.toml
