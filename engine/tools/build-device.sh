#!/bin/sh
# The device library (aarch64 musl) and its PC-side checks, then a new, never-overwritten
# build folder made active for HOM3OS's image build (details at the end of this script).
#   sh tools/build-device.sh
# Optional, in the environment:
#   HOM3_WALLPAPER=/path/picture.jpg   the picture behind the app on the device (else
#                                      wallpaper/wallpaper.jpg here, when there is one; else none)
#   HOM3_WIN_OUT=/mnt/c/.../folder     under WSL: each build is also copied into a folder of its
#                                      own there, and the two lines for HOM3OS's serial sender
#                                      (send.ps1, beside that folder unless HOM3_SEND_PS1 names
#                                      it) are printed
cd "$(dirname "$0")/.." || exit 1
ROOT=$(pwd)
chmod +x tools/musl-cc 2>/dev/null
[ -x "$HOME/musl-aarch64/bin/musl-gcc" ] || { echo "== STOP: the musl toolchain is missing (~/musl-aarch64); HOM3OS's tools/build-musl.sh makes it"; exit 1; }
WPSRC="${HOM3_WALLPAPER:-wallpaper/wallpaper.jpg}"
if [ -n "$HOM3_WALLPAPER" ] && [ ! -f "$HOM3_WALLPAPER" ]; then echo "== STOP: HOM3_WALLPAPER=$HOM3_WALLPAPER is not a file"; exit 1; fi
# /mnt/c/Users/you -> C:\Users\you (a drive as WSL mounts it); any other path as it is
winpath() {
  case "$1" in
    /mnt/[a-z]/*) printf '%s:%s' "$(printf '%s' "$1" | cut -c6 | tr a-z A-Z)" "$(printf '%s' "$1" | cut -c7- | tr / '\\')" ;;
    *) printf '%s' "$1" ;;
  esac
}
# the toolchain as installed, named before it builds (nothing is fetched here)
echo "   Rust: $(rustc --version); $(cargo --version)"
if [ ! -d "$(rustc --print sysroot)/lib/rustlib/aarch64-unknown-linux-musl" ]; then
  echo "== STOP: Rust's aarch64 musl target is not installed. Once: rustup target add aarch64-unknown-linux-musl"
  exit 1
fi
# Rust's std asks for libgcc_s (a shared unwinder) inside a musl shared library; the board has
# none. Rust's own static unwinder (LLVM libunwind, shipped with the musl target) is linked in.
UNW="$(rustc --print sysroot)/lib/rustlib/aarch64-unknown-linux-musl/lib/self-contained/libunwind.a"
[ -f "$UNW" ] || { echo "== STOP: $UNW not found"; exit 1; }
mkdir -p client/target/unwind && cp "$UNW" client/target/unwind/libgcc_s.a
STAMP="$(date +%Y%m%d-%H%M%S) from $(basename "$(dirname "$(cd "$ROOT" && pwd -P)")")"
# with the JavaScript engine that tools/build.sh (tools/quickjs.sh) built for the device, always: an
# engine without it never reaches the board, so a missing or failed one stops here
QJD=$(cat "$HOME/hom3engine-js/device.dir" 2>/dev/null)
JS_OK=""
if [ -z "$QJD" ] || [ ! -f "$QJD/libhom3qjs.a" ]; then
  echo "== STOP: no QuickJS for the device: run sh tools/build.sh first; its QUICKJS DEVICE line says why"
  exit 1
fi
( cd client && RUSTFLAGS="-C target-feature=-crt-static -L native=$ROOT/client/target/unwind" \
  CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="$ROOT/tools/musl-cc" HOM3_BUILD_STAMP="$STAMP" HOM3_QJS_LIB="$QJD" \
  cargo build --release --lib --target aarch64-unknown-linux-musl ) > "$HOME/engine-device.log" 2>&1 && ! grep -q "^error" "$HOME/engine-device.log" && JS_OK=1
if [ -n "$JS_OK" ]; then
  echo "   JavaScript: the device engine has QuickJS"
else
  echo "   JavaScript: the device engine did not build with QuickJS; the first error:"
  grep -m1 -A10 "^error" "$HOME/engine-device.log" | sed 's/^/     /'
  echo "== STOP: the device engine would have no JavaScript. More: tail -25 ~/engine-device.log"
  exit 1
fi
SO=client/target/aarch64-unknown-linux-musl/release/libhom3nfe.so
[ -f "$SO" ] || { echo "== STOP: device build failed. More: tail -25 ~/engine-device.log"; exit 1; }
NEED=$(aarch64-linux-gnu-readelf -d "$SO" | grep NEEDED | sed 's/.*\[\(.*\)\]/\1/' | tr '\n' ' ')
case "$NEED" in
  *gcc_s*|*stdc++*|*ld-linux*|*libm.so.6*|*libc.so.6*) echo "== STOP: the library needs what the board lacks: $NEED"; exit 1 ;;
esac
for f in hom3nfe_start hom3nfe_games; do
  aarch64-linux-gnu-nm -D --defined-only "$SO" | grep -q " T $f$" || { echo "== STOP: $f is not exported"; exit 1; }
done
echo "   links only against: $NEED"
echo "   exports: hom3nfe_start hom3nfe_games"
# Rollback-safe outputs: every build gets its own folder, never reused or overwritten.
#   ~/hom3engine-builds/<date-time>-<sha8>/   libhom3nfe.so, hom3os_screens.py, SHA256SUMS, BUILD.txt
#   ~/hom3engine-out  ->  the active build (a link; HOM3OS's image build reads through it)
# Nothing is deleted. A real ~/hom3engine-out folder from an older version is moved, not removed.
SHA8=$(sha256sum "$SO" | cut -c1-8)
ID="$(date +%Y%m%d-%H%M%S)-$SHA8"
B="$HOME/hom3engine-builds/$ID"
mkdir -p "$HOME/hom3engine-builds"
[ -e "$B" ] && { echo "== STOP: $B already exists (nothing overwritten)"; exit 1; }
mkdir "$B" || exit 1
cp "$SO" "$B/libhom3nfe.so" && cp server/hom3os_screens.py "$B/hom3os_screens.py" || { echo "== STOP: could not copy into $B"; exit 1; }
# the wallpaper (optional): it goes to /etc/hom3os/wallpaper.jpg on the card
WP=""
if [ -f "$WPSRC" ]; then cp "$WPSRC" "$B/wallpaper.jpg" && WP="wallpaper.jpg"; fi
# the notices that travel with the build: THIRD_PARTY_NOTICES.md, which has every part made by
# others with its licence, and what this build was made from
SR=$(rustc --print sysroot)
QJS=""
[ -n "$JS_OK" ] && QJS=$(dirname "$QJD")
{
  cat THIRD_PARTY_NOTICES.md
  printf '\n## This build\n\n%s\n\n' "$ID"
  echo "Rust: $(rustc --version); $(cargo --version)"
  if [ -n "$QJS" ] && [ -f "$QJS/SOURCE.txt" ]; then
    echo "QuickJS, compiled in:"
    sed 's/^/  /' "$QJS/SOURCE.txt"
  else
    echo "QuickJS: not in this build (the engine was built without JavaScript)"
  fi
} > "$B/NOTICE"
NR=""
if [ -f "$SR/share/doc/rust/COPYRIGHT-library.html" ]; then
  cp "$SR/share/doc/rust/COPYRIGHT-library.html" "$B/NOTICE-rust-library.html" && NR="NOTICE-rust-library.html"
else
  echo "   NOTICE: this Rust toolchain has no share/doc/rust/COPYRIGHT-library.html; the build's NOTICE names Rust's licences without it"
fi
( cd "$B" && sha256sum libhom3nfe.so hom3os_screens.py $WP NOTICE $NR > SHA256SUMS )
{
  echo "build: $ID"
  echo "made: $(date -Iseconds)"
  echo "from: $ROOT"
  echo "rustc: $(rustc --version)"
  echo "cargo: $(cargo --version)"
  if [ -n "$QJS" ] && [ -f "$QJS/SOURCE.txt" ]; then
    grep -E '^(source|sha256|version):' "$QJS/SOURCE.txt" | sed 's/^/quickjs /'
  else
    echo "quickjs: not in this build"
  fi
  echo "links against: $NEED"
} > "$B/BUILD.txt"
PREV=""
if [ -L "$HOME/hom3engine-out" ]; then
  PREV=$(basename "$(readlink "$HOME/hom3engine-out")")
elif [ -e "$HOME/hom3engine-out" ]; then
  KEEP="$HOME/hom3engine-builds/$(date -r "$HOME/hom3engine-out" +%Y%m%d-%H%M%S)-earlier"
  mv "$HOME/hom3engine-out" "$KEEP" && PREV=$(basename "$KEEP")
  echo "   kept the older output as $KEEP"
fi
ln -sfn "$B" "$HOME/hom3engine-out"
if [ -n "$HOM3_WIN_OUT" ]; then
  W="$HOM3_WIN_OUT/$ID"
  { mkdir -p "$W" && cp "$B/libhom3nfe.so" "$B/hom3os_screens.py" "$B/SHA256SUMS" "$B/NOTICE" "$W/" && { [ -z "$WP" ] || cp "$B/$WP" "$W/"; } && { [ -z "$NR" ] || cp "$B/$NR" "$W/"; }; } || echo "   note: the build could not be copied to $W"
fi
echo "== built $ID (libhom3nfe.so $(wc -c < "$SO") bytes); active now: ~/hom3engine-out -> ~/hom3engine-builds/$ID"
cat "$B/SHA256SUMS"
[ -n "$PREV" ] && echo "   roll back to the previous build any time: sh tools/builds.sh use $PREV"
if [ -n "$HOM3_WIN_OUT" ]; then
  WW=$(winpath "$HOM3_WIN_OUT")
  SEND=$(winpath "${HOM3_SEND_PS1:-$(dirname "$HOM3_WIN_OUT")/send.ps1}")
  echo "   serial path (no flash), the two lines to paste into PowerShell:"
  printf '   powershell -ExecutionPolicy Bypass -File %s %s\\%s\\hom3os_screens.py /app/hom3os_screens.py\n' "$SEND" "$WW" "$ID"
  printf '   powershell -ExecutionPolicy Bypass -File %s %s\\%s\\libhom3nfe.so /usr/lib/hom3os/libhom3nfe.so\n' "$SEND" "$WW" "$ID"
fi
