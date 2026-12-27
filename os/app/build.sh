#!/usr/bin/env bash
# The HOM3 app for HOM3OS as one file: the program store that a card or a
# virtual machine gets beside HOM3OS.
#
#   bash app/build.sh
#
# In it: musl, OpenSSL, zlib, SQLite, libffi and Python, compiled here for
# 64-bit ARM; the Python packages the app uses, as their makers publish them;
# the app, from its own repository; HOM3's engine, from ../engine; and fonts.
# Whatever is fetched comes from its own maker and is held to the SHA-256 or
# the commit in pins.txt and packages.txt. Anything else stops the build.
#
# It works in app/work/ and leaves in app/out/:
#   store.bin               for card/make.sh and vm/make.sh
#   THIRD_PARTY_NOTICES.md  every part in it: version, license, license text
#
# A finished part stays in app/work/: run it again, and it goes on from there.
# An app/out/ from before is moved aside. Nothing outside app/ is changed, but
# for Rust: rustup adds the compiler and its library for musl to what you have.
set -euo pipefail
cd "$(dirname "$0")"
HERE="$PWD"; W="$HERE/work"; OUT="$HERE/out"
RUST="$(sed -n 's/^channel = "\(.*\)"$/\1/p' ../rust-toolchain.toml)"
ARM=aarch64-linux-gnu
. ./get.sh

# ---- can it be built here at all
case "$HERE" in
    *" "*) die "this folder has a space in its name, and OpenSSL's and Python's builds can't work in one: $HERE" ;;
    /mnt/[a-z]/*) die "this is a Windows drive: $HERE. Clone into your Linux home folder instead (cd ~), where links and permissions work" ;;
esac
MISSING=""
for t in git curl make gcc perl python3 rustup $ARM-gcc $ARM-strip; do command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"; done
echo '#include <stdio.h>' | gcc -E - > /dev/null 2>&1 || MISSING="$MISSING C-headers"
python3 -m pip --version > /dev/null 2>&1 || MISSING="$MISSING pip"
[ -z "$MISSING" ] || die "missing:$MISSING
   sudo apt update
   sudo apt install -y git curl make gcc libc6-dev perl python3 python3-pip gcc-$ARM rustup"
[ -n "$RUST" ] || die "../rust-toolchain.toml names no compiler"
[ -f ../../engine/tools/build-device.sh ] || die "the engine is missing: ../../engine. This build needs the whole repository, not os/ alone"
FREE=$(( $(df -Pk . | awk 'NR == 2 { print $4 }') / 1000000 ))
USED=0; [ ! -d "$W" ] || USED=$(( $(du -sk "$W" | cut -f1) / 1000000 ))
cat <<TEXT
== The HOM3 app for HOM3OS, from its source
   Time: about ten minutes, longer on an old computer or a slow line.
   Room: 2 GB in app/work/, and $FREE GB are free here. About 250 MB is fetched first.
   You can stop it and start it again: it goes on where it was.
TEXT
[ $((FREE + USED)) -ge 2 ] || die "that's too little room"
mkdir -p "$W/get" "$W/log"
T0=$SECONDS
said() { printf '   %-10s ' "$1"; }
took() { printf '%d:%02d\n' $(( (SECONDS - $1) / 60 )) $(( (SECONDS - $1) % 60 )); }

# ---- 1. everything that comes from somewhere else
echo "== 1 of 3: fetching"
for p in musl openssl zlib libffi spacegrotesk jetbrainsmono; do
    get_file $p
    declare "FILE_$p=$GOT"
done
for p in sqlite python sgp4; do
    get_repo $p
    declare "REPO_$p=$GOT"
done
# of the app's repository: the app, what it shows, and one package that PyPI
# has as source alone; not its voice programs and packages for other computers
get_repo app /app/ /assets/ /docs/CONNECT_YOUR_RADIO.md '/vendored-wheels/crcmod-*' '/*.md' '/*.txt'
REPO_app="$GOT"
WHEELS="$W/get/packages-$(sha packages.txt | cut -c1-8)"
mkdir -p "$WHEELS"
wheels() {   # LIST: pip gets the packages it names, each held to its SHA-256 in it
    python3 -m pip download --disable-pip-version-check --no-input --no-cache-dir -q --no-deps --only-binary=:all: \
        --platform musllinux_1_2_aarch64 --platform musllinux_1_1_aarch64 --python-version 3.12 --implementation cp --abi cp312 \
        --find-links "$REPO_app/vendored-wheels" --require-hashes -r "$1" -d "$WHEELS" < /dev/null
}
if ! python3 -IB assemble.py packages packages.txt "$WHEELS"; then
    echo "   $(grep -c == packages.txt) Python packages"
    if ! wheels packages.txt; then
        # pip stops at the first one it can't get. So each by itself, and all that are missing have their names here
        curl -fsSL --max-time 30 -o /dev/null https://pypi.org/simple/six/ || die "the Python packages could not be fetched: https://pypi.org doesn't answer (is this computer online?)"
        LOST=""
        while read -r line; do
            echo "$line" > "$W/get/one.txt"
            wheels "$W/get/one.txt" > /dev/null 2>&1 || LOST="$LOST ${line%% *}"
        done < <(grep == packages.txt)
        [ -z "$LOST" ] || die "neither PyPI nor the app's repository has these as packages.txt names them:$LOST"
    fi
    python3 -IB assemble.py packages packages.txt "$WHEELS" || die "$WHEELS doesn't have every package that packages.txt names, and nothing else. Move it away and run this again"
fi
has_musl() { [ -d "$(RUSTUP_TOOLCHAIN=$RUST rustc --print sysroot 2> /dev/null)/lib/rustlib/aarch64-unknown-linux-musl" ]; }
if ! has_musl; then
    echo "   Rust $RUST with its library for musl"
    { rustup toolchain install "$RUST" --profile minimal --no-self-update && rustup target add --toolchain "$RUST" aarch64-unknown-linux-musl; } > "$W/log/rustup.log" 2>&1 && has_musl \
        || { tail -n 5 "$W/log/rustup.log" >&2; die "rustup could not add Rust's library for musl"; }
fi

# ---- 2. what is compiled here
echo "== 2 of 3: compiling"
JOBS="$(nproc)"
FLAGS="-O2 -fPIC -mno-outline-atomics"
# where and when a file was compiled is no part of the result: the same source
# gives the same files (but for the engine's, which carries its date)
export SOURCE_DATE_EPOCH=1767225600
part() {   # NAME NEEDS...: runs make_NAME in an empty folder, and keeps what it leaves in $TO. NEEDS: the parts it is built with. Its folder is in PART
    local name=$1 key steps t=$SECONDS
    shift
    # its folder is named after everything it depends on: its steps in here, the
    # pins of what they use, the compiler, the parts it needs. When one of them
    # changes, it is built anew, in a new folder (where all this lies is no part
    # of it)
    steps="$(declare -f "make_$name")"
    key="$({ echo "$steps"; for p in $(grep -oE '(FILE|REPO)_[a-z0-9]+' <<< "$steps" | sort -u); do grep "^${p#*_} " pins.txt; done
             echo "$FLAGS $MUSL $SOURCE_DATE_EPOCH"; cat cc.sh getauxval.c; printf '%s\n' "$@"; } | sed "s|$HERE||g" | sha256sum | cut -c1-8)"
    PART="$W/made/$name-$key"
    said "$name"
    if [ -f "$PART.done" ]; then echo "there from before"; return; fi
    rm -rf "${PART:?}" "$W/build/$name"
    mkdir -p "$PART" "$W/build/$name"
    TO="$PART" logged "$name" "in_folder" "$W/build/$name" "make_$name"
    rm -rf "$W/build/$name"
    touch "$PART.done"
    took $t
}
in_folder() { cd "$1"; "$2"; }
make_openssl() {
    tar -xf "$FILE_openssl" --strip-components=1
    # nothing it would load while it runs (no-module), and nothing that needs
    # the Linux headers, which musl doesn't bring
    ./Configure linux-aarch64 no-shared no-module no-tests no-apps no-docs no-engine no-afalgeng no-async \
        -DOPENSSL_NO_SECURE_MEMORY $FLAGS --prefix=/usr --openssldir=/etc/ssl --libdir=lib CC="$CC"
    make -j"$JOBS"
    make DESTDIR="$TO" install_sw
    cp LICENSE.txt "$TO/LICENSE"
}
make_zlib() {
    tar -xf "$FILE_zlib" --strip-components=1
    CFLAGS="$FLAGS" ./configure --static --prefix=/usr
    make -j"$JOBS"
    make DESTDIR="$TO" install
    cp LICENSE "$TO/LICENSE"
}
make_libffi() {
    tar -xf "$FILE_libffi" --strip-components=1
    CFLAGS="$FLAGS" ./configure --host=aarch64-linux-musl --build="$(sh ./config.guess)" --prefix=/usr --libdir=/usr/lib \
        --disable-shared --enable-static --with-pic --disable-docs --disable-multi-os-directory --disable-exec-static-tramp
    make -j"$JOBS"
    make DESTDIR="$TO" install
    cp LICENSE "$TO/LICENSE"
}
make_sqlite() {
    # its one big file is made with this computer's compiler, and compiled for the board
    CC=gcc "$REPO_sqlite/configure" --disable-tcl
    make sqlite3.c sqlite3.h
    "$CC" $FLAGS -DSQLITE_THREADSAFE=1 -DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS \
        -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_DEFAULT_MEMSTATUS=0 -c sqlite3.c -o sqlite3.o
    mkdir -p "$TO/usr/lib" "$TO/usr/include"
    $ARM-ar rcs "$TO/usr/lib/libsqlite3.a" sqlite3.o
    cp sqlite3.h "$TO/usr/include/"
    cp "$REPO_sqlite/LICENSE.md" "$TO/LICENSE"
}
make_buildpython() {   # a Python 3.12 for this computer, where it has none: Python is built with one of its own kind
    unset AR RANLIB
    CC=gcc "$REPO_python/configure" --prefix="$TO" --without-ensurepip --disable-test-modules
    make -j"$JOBS"
    make install
}
make_python() {
    # (named from here: Python carries the name of its source's folder)
    local src="../../get/${REPO_python##*/}"
    "$CC" $FLAGS -c "$HERE/getauxval.c" -o getauxval.o
    # its code lies where HOM3OS has the room for a big program, and each of
    # its threads gets a stack of 1 MiB (musl's own choice is 128 KiB)
    CFLAGS="$FLAGS" LIBS="$PWD/getauxval.o" LDFLAGS="-Wl,-Ttext-segment=0x10000000 -Wl,-z,stack-size=1048576" PKG_CONFIG=false \
        ZLIB_CFLAGS="-I$ZLIB/usr/include" ZLIB_LIBS="-L$ZLIB/usr/lib -lz" \
        LIBSQLITE3_CFLAGS="-I$SQLITE/usr/include" LIBSQLITE3_LIBS="-L$SQLITE/usr/lib -lsqlite3" \
        LIBFFI_CFLAGS="-I$LIBFFI/usr/include" LIBFFI_LIBS="-L$LIBFFI/usr/lib -lffi" \
        "$src/configure" --host=aarch64-linux-musl --build="$(sh "$src/config.guess")" --with-build-python="$PY312" --prefix=/usr \
        --disable-shared --disable-ipv6 --without-ensurepip --disable-test-modules --with-openssl="$OPENSSL/usr" --with-openssl-rpath=no \
        ac_cv_file__dev_ptmx=no ac_cv_file__dev_ptyp=no ac_cv_file__dev_ptc=no ac_cv_buggy_getaddrinfo=no ac_cv_prog_HAS_GIT=not-found
    make -j"$JOBS"
    make DESTDIR="$TO" install
    for m in _ssl _hashlib zlib _sqlite3 _ctypes; do
        ls "$TO/usr/lib/python3.12/lib-dynload/$m".*.so
    done
}
make_engine() {   # with its own scripts, on a copy, in a home folder of its own: they find nothing of yours there, and leave nothing in yours
    mkdir -p hom3os
    cp -r "$HERE/../../engine" hom3os/engine
    rm -rf hom3os/engine/client/target
    cd hom3os/engine
    export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}" CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_TOOLCHAIN="$RUST" HOME="$HOMEDIR"
    unset CC AR RANLIB HOM3_WALLPAPER HOM3_WIN_OUT HOM3_QJS_DIR
    rm -rf "$HOME/hom3engine-js"
    sh tools/quickjs.sh
    sh tools/build-device.sh
    cp -r "$HOME/hom3engine-out/." "$TO/"
}

# musl by its own script, into the home folder where the engine's build looks for it
HOMEDIR="$W/home-$({ grep '^musl ' pins.txt; cat musl.sh; } | sha256sum | cut -c1-8)"
MUSL="$HOMEDIR/musl-aarch64"
said musl
if [ -x "$MUSL/bin/musl-gcc" ]; then echo "there from before"
else t=$SECONDS; bash musl.sh "$MUSL" > "$W/log/musl.sh.log" || die "musl did not build (above)"; took $t; fi
mkdir -p "$W/bin"
install -m 755 cc.sh "$W/bin/hom3-cc"
export PATH="$W/bin:$PATH" HOM3_MUSL="$MUSL" HOM3_HERE="$HERE" CC=hom3-cc AR=$ARM-ar RANLIB=$ARM-ranlib
part openssl; OPENSSL="$PART"
part zlib;    ZLIB="$PART"
part libffi;  LIBFFI="$PART"
part sqlite;  SQLITE="$PART"
PY312="$(command -v python3.12 || true)"
if [ -z "$PY312" ]; then part buildpython; PY312="$PART/bin/python3.12"; fi
part python "$OPENSSL" "$ZLIB" "$LIBFFI" "$SQLITE" "$PY312"; PYTHON="$PART"
part engine "$RUST" "$(cd ../../engine && find . -path ./client/target -prune -o -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum | sha256sum)"; ENGINE="$PART"

# ---- 3. put together, looked through, packed
echo "== 3 of 3: putting it together"
rm -rf "$W/stage" "$W/out"
mkdir -p "$W/out"
cp -a "$PYTHON" "$W/stage"
python3 -IB assemble.py stage "$W/stage" --musl "$MUSL" --packages "$WHEELS" --sgp4 "$REPO_sgp4" --app "$REPO_app" --engine "$ENGINE" \
    --fonts ../../engine/fonts --faces "$FILE_spacegrotesk" "$FILE_jetbrainsmono" --python "$PY312" --strip $ARM-strip --hide "$HERE"
python3 -IB licenses.py "$W/stage" "$W/out/THIRD_PARTY_NOTICES.md" --musl "$MUSL" --openssl "$OPENSSL" --zlib "$ZLIB" --libffi "$LIBFFI" --sqlite "$SQLITE" \
    --python "$REPO_python" --app "$REPO_app" --engine "$ENGINE"
mkdir -p "$W/stage/usr/share/doc"
cp "$W/out/THIRD_PARTY_NOTICES.md" "$W/stage/usr/share/doc/"
python3 -IB pack.py "$W/stage" "$W/out/store.bin"
if [ -e "$OUT" ]; then
    OLD="$OUT-$(date -r "$OUT" +%Y%m%d-%H%M%S)"
    [ ! -e "$OLD" ] || die "$OLD is there already: move it away and run this again"
    mv "$OUT" "$OLD"
    echo "== the app/out/ from before is now app/${OLD##*/}/"
fi
mv "$W/out" "$OUT"
cat <<TEXT
== done in $(( (SECONDS - T0) / 60 )) minutes: app/out/store.bin
   $(stat -c%s out/store.bin) bytes, SHA-256 $(sha out/store.bin)
   What is in it, with every license: app/out/THIRD_PARTY_NOTICES.md
   In a window (after bash build.sh vm):   bash vm/make.sh my-hom3os.zip app/out/store.bin
   On a card (README.md, Build it):        bash card/make.sh my-card.img hom3os.bin app/out/store.bin
TEXT
