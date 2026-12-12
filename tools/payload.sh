#!/bin/sh
# Build Encore's payload, the sandboxed app's / (Matte's
# docs/apps/oci-publishing.md), into dist/payload-x86_64/ and
# dist/payload-x86_64.tar.zst, with dist/manifest-x86_64.json:
#
#   app/bin/tvos-encore          Encore, static
#   app/lib/libpulse.so.0        the sound bridge, for Soloist only
#   app/lib/libc.so.6 ...        Soloist's libraries: glibc's libc and libm,
#                                libatomic, libgcc_s (Soloist needs glibc 2.38+)
#   lib64/ld-linux-x86-64.so.2   Soloist's loader
#
# appd adds /etc/resolv.conf (the box's DNS) and refuses a payload with
# one. Soloist itself is not in it: Encore downloads it from Spotify on the
# TV and runs it from memory (every folder it may write is noexec).
#
# Usage: tools/payload.sh [libs]
#   [libs]  folders, ':'-separated, with ld-linux-x86-64.so.2, libc.so.6,
#           libm.so.6, libatomic.so.1, libgcc_s.so.1; the first that has a
#           file wins. Default: Ubuntu 24.04's, /lib/x86_64-linux-gnu:/lib64.
#           A Matte image's output/<board>/target/lib:.../target/lib64 works.
set -eu
case "${1:-}" in -h|--help) sed -n '2,/^set/s/^# \{0,1\}//p' "$0" | sed '$d'; exit 0 ;; esac
cd "$(dirname "$0")/.."
libs=${1:-/lib/x86_64-linux-gnu:/lib64}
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

stage=dist/payload-x86_64
rm -rf "$stage" && mkdir -p "$stage"
# The container's /: the app runs as its own user, who must enter it.
chmod 0755 "$stage"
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

# Reproducible: fixed order, owner and times.
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 -C "$stage" -cf - . | zstd -q -19 -f -o dist/payload-x86_64.tar.zst
cp manifest.json dist/manifest-x86_64.json
grep -q '"arch": "x86_64"' dist/manifest-x86_64.json || { echo "manifest.json isn't for x86_64" >&2; exit 1; }
echo "dist/payload-x86_64.tar.zst dist/manifest-x86_64.json"
