#!/usr/bin/env bash
# musl, the C library of the programs on HOM3OS, for 64-bit ARM: the library,
# its headers, and musl-gcc, which compiles with them.
#
#   bash app/musl.sh            into ~/musl-aarch64, where the engine's build
#                               for a board looks for it
#   bash app/musl.sh FOLDER     into FOLDER
#
# The source is musl's own release, held to the SHA-256 in pins.txt. A folder
# that is there already is left as it is.
set -euo pipefail
TO="${1:-$HOME/musl-aarch64}"
case "$TO" in /*) ;; *) TO="$PWD/$TO" ;; esac
cd "$(dirname "$0")"
W="$PWD/work"
. ./get.sh
case "$TO$W" in *" "*) die "musl can't be built in a folder with a space in its name: $W, $TO" ;; esac
if [ -x "$TO/bin/musl-gcc" ] && [ -f "$TO/lib/libc.so" ]; then echo "== musl is there already: $TO"; exit 0; fi
[ ! -e "$TO" ] || die "$TO is there and isn't a finished musl. Move it away and run this again"
MISSING=""
for t in curl make gcc aarch64-linux-gnu-gcc; do command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"; done
[ -z "$MISSING" ] || die "missing:$MISSING
   sudo apt install -y curl make gcc gcc-aarch64-linux-gnu"
get_file musl
B="$W/build/musl"
build() {
    tar -xf "$GOT" -C "$B" --strip-components=1
    cd "$B"
    # (named outright: left to itself, it makes musl-gcc only where it finds glibc's headers)
    CC=aarch64-linux-gnu-gcc CFLAGS="-ffile-prefix-map=$B=musl" ./configure --prefix="$TO" --target=aarch64-linux-gnu --enable-wrapper=gcc
    make -j"$(nproc)"
    # (its last step puts the loader into /lib of this computer, which nobody
    # needs and only root could do: DESTDIR keeps it in here)
    make DESTDIR="$B/to" install
    cp COPYRIGHT "to$TO/COPYRIGHT"
}
rm -rf "${B:?}"
mkdir -p "$B"
logged musl build
[ -x "$B/to$TO/bin/musl-gcc" ] && [ -f "$B/to$TO/lib/libc.so" ] || die "musl's build left no musl-gcc or no libc.so: see $W/log/musl.log"
mkdir -p "$(dirname "$TO")"
mv "$B/to$TO" "$TO"
rm -rf "${B:?}"
echo "== done: musl $(pin musl 2) for 64-bit ARM in $TO"
