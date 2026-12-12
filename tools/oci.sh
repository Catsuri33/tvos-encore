#!/bin/sh
# Build Encore as a sandboxed Matte app (Matte's docs/apps/oci-publishing.md):
# an OCI layout in <out>, at tag <version>, signed with <key.pem>. The
# payload, the container's /:
#
#   app/bin/tvos-encore          Encore, static
#   app/lib/libpulse.so.0        the sound bridge, for Soloist only
#   app/lib/libc.so.6 ...        Soloist's libraries: glibc's libc and libm,
#                                libatomic, libgcc_s (Soloist needs glibc 2.38+)
#   lib64/ld-linux-x86-64.so.2   Soloist's loader
#
# (appd adds /etc/resolv.conf, the box's DNS, and refuses a payload that
# has one.)
#
# Soloist itself is not in it: Encore downloads it from Spotify on the TV
# and runs it from memory (every folder it may write is noexec).
#
# Usage: tools/oci.sh <matte> <libs> <key.pem> <out> [reference]
#   <matte>      a Matte checkout: its matte-appctl packs and signs
#   <libs>       a folder with ld-linux-x86-64.so.2, libc.so.6, libm.so.6,
#                libatomic.so.1, libgcc_s.so.1, e.g. a Matte image's
#                output/<board>/target/lib, or /lib/x86_64-linux-gnu on
#                Ubuntu 24.04 (with /lib64 for the loader: give both, the
#                first that has a file wins)
#   [reference]  where it will be pushed, ghcr.io/ghadisaab/encore by default
set -eu
cd "$(dirname "$0")/.."
[ $# -ge 4 ] || { sed -n '2,/^set/s/^# \{0,1\}//p' "$0" | sed '$d'; exit 2; }
matte=$(cd "$1" && pwd); libs=$2; key=$3; out=$4
reference=${5:-ghcr.io/ghadisaab/encore}
version=$(tools/version.sh)
target=x86_64-unknown-linux-gnu

# Encore static: the payload's glibc is Soloist's, not built against.
CARGO_TARGET_DIR=target/static RUSTFLAGS="-C target-feature=+crt-static" \
    cargo build --release --locked --target "$target" --bin tvos-encore
cargo build --release --locked --target "$target" -p pulse-bridge
encore=target/static/$target/release/tvos-encore
bridge=target/$target/release/libpulse.so
if objdump -p "$encore" | grep -q NEEDED; then
    echo "$encore isn't static" >&2; exit 1
fi
objdump -p "$bridge" | grep -q 'SONAME *libpulse.so.0' || { echo "the bridge's soname isn't libpulse.so.0" >&2; exit 1; }

find_lib() {
    for d in $(echo "$libs" | tr ':' ' '); do
        [ -e "$d/$1" ] && { echo "$d/$1"; return; }
    done
    echo "no $1 in $libs" >&2; exit 1
}

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -D -m 0755 "$encore" "$stage/app/bin/tvos-encore"
install -D -m 0755 "$bridge" "$stage/app/lib/libpulse.so.0"
for lib in libc.so.6 libm.so.6 libatomic.so.1 libgcc_s.so.1; do
    install -D -m 0755 "$(readlink -f "$(find_lib $lib)")" "$stage/app/lib/$lib"
done
install -D -m 0755 "$(readlink -f "$(find_lib ld-linux-x86-64.so.2)")" "$stage/lib64/ld-linux-x86-64.so.2"

# The bridge must load with the payload's glibc.
have=$(strings "$stage/app/lib/libc.so.6" | sed -n 's/^GLIBC_\([0-9.]*\)$/\1/p' | sort -V | tail -n1)
need=$(objdump -T "$bridge" | sed -n 's/.*GLIBC_\([0-9.]*\).*/\1/p' | sort -V | tail -n1)
if [ "$(printf '%s\n%s\n' "$need" "$have" | sort -V | tail -n1)" != "$have" ]; then
    echo "the bridge needs glibc $need, the payload's is $have" >&2; exit 1
fi

rm -rf "$out"
cargo run -q --manifest-path "$matte/src/Cargo.toml" -p matte-appctl -- \
    pack manifest.json "$stage" "$out" --tag "$version" --key "$key" \
    --reference "$reference" --banner encore-tile.png
echo "$out: $reference:$version"
