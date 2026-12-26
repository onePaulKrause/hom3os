#!/bin/sh
# The JavaScript engine (QuickJS, MIT). Its source is third_party/quickjs: the files of one
# upstream commit that the engine needs, unchanged, each pinned in tools/quickjs.sha256. It is
# compiled for this PC, and for the device when the cross tools are here, into ~/hom3engine-js,
# and run once on the PC. A file that is missing, changed or not on the list stops the build: an
# engine without JavaScript must never reach the board. (Another QuickJS on purpose, for one run:
# HOM3_QJS_DIR=/path/to/its/source HOM3_QJS_ANY=1 sh tools/build.sh.) docs/REFERENCE.md, JavaScript.
PIN=tools/quickjs.sha256
S=third_party/quickjs
PINNED="pinned"
stop() {
  rm -f "$HOME/hom3engine-js/pc.dir" "$HOME/hom3engine-js/device.dir"
  echo "   QUICKJS: STOP: $1"
  exit 1
}
if [ -n "$HOM3_QJS_DIR" ]; then
  [ "$HOM3_QJS_ANY" = 1 ] || stop "HOM3_QJS_DIR is set without HOM3_QJS_ANY=1 (a source that is not the pinned one is used only on purpose)"
  S="$HOM3_QJS_DIR"
  PINNED="NOT the pinned source: HOM3_QJS_ANY=1"
fi
[ -f "$S/quickjs.h" ] || stop "$S has no quickjs.h (this copy of the source is incomplete: get it again)"
if [ "$PINNED" = pinned ]; then
  BAD=$(grep -v '^#' "$PIN" | (cd "$S" && sha256sum -c --quiet - 2>&1) | head -1)
  [ -z "$BAD" ] || stop "$S is not as $PIN has it ($BAD); this copy of the source is damaged: get it again"
  for f in $(ls "$S"); do
    grep -q "  $f\$" "$PIN" || stop "$S/$f is not in $PIN: nothing but the pinned files is compiled"
  done
fi
FULL=$( (cd "$S" && cat *.c *.h) | sha256sum | cut -d' ' -f1)
SUM=$(echo "$FULL" | cut -c1-16)
# the engine's own sources: the amalgam alone, or the core files (no programs, no libc layer)
if [ -f "$S/quickjs-amalgam.c" ]; then
  FILES="$S/quickjs-amalgam.c"
else
  FILES=""
  for f in "$S"/*.c; do
    case "$(basename "$f")" in
      qjs.c|qjsc.c|run-test262.c|unicode_gen.c|repl.c|standalone.c|api-test.c|ctest.c|quickjs-libc.c|*fuzz*|*gen*) ;;
      *) FILES="$FILES $f" ;;
    esac
  done
fi
N=$(echo $FILES | wc -w)
V=$(cat "$S/VERSION" 2>/dev/null | head -1)
O="$HOME/hom3engine-js/quickjs-$SUM"
mkdir -p "$O/pc" "$O/device"
FLAGS="-O2 -fPIC -std=gnu11 -D_GNU_SOURCE -DCONFIG_VERSION=\"${V:-hom3}\" -I$S -w"
# the file names QuickJS's own checks carry into the compiled code say quickjs/<file>, not the
# folder on this PC it was compiled from; a compiler without the flag compiles as before
MAP="-ffile-prefix-map=$S=quickjs"
PCMAP=""
echo 'int x;' | gcc $MAP -x c -c - -o /dev/null 2> /dev/null && PCMAP="$MAP"
pcfail=""
for f in $FILES client/js/hom3js.c; do
  gcc $FLAGS $PCMAP -c "$f" -o "$O/pc/$(basename "$f" .c).o" 2> "$O/pc.err" || { pcfail=$(grep -m1 "error" "$O/pc.err"); break; }
done
if [ -z "$pcfail" ]; then
  gcc $FLAGS client/js/probe.c "$O"/pc/*.o -lm -lpthread -o "$O/probe" 2> "$O/pc.err" || pcfail=$(grep -m1 "error\|undefined" "$O/pc.err")
fi
# the device: the same cross compiler the engine links with (tools/musl-cc: musl-gcc over
# aarch64-linux-gnu-gcc); musl-gcc alone would compile for this PC
MG="$HOME/musl-aarch64/bin/musl-gcc"
devfail=""
if [ -x "$MG" ] && command -v aarch64-linux-gnu-gcc > /dev/null 2>&1; then
  DEVMAP=""
  echo 'int x;' | sh tools/musl-cc $MAP -x c -c - -o /dev/null 2> /dev/null && DEVMAP="$MAP"
  for f in $FILES client/js/hom3js.c; do
    sh tools/musl-cc $FLAGS $DEVMAP -c "$f" -o "$O/device/$(basename "$f" .c).o" 2> "$O/device.err" || { devfail=$(grep -m1 "error" "$O/device.err"); break; }
  done
  if [ -z "$devfail" ] && command -v file > /dev/null 2>&1 && ! file "$O/device/hom3js.o" | grep -q "aarch64"; then
    devfail="the device objects are not aarch64 ($(file -b "$O/device/hom3js.o" | cut -c1-60))"
  fi
else
  devfail="no cross compiler (~/musl-aarch64/bin/musl-gcc and aarch64-linux-gnu-gcc)"
fi
echo "   QUICKJS: $S ${V:+version $V }sha256 $SUM... ($PINNED), $N source file(s)"
rm -f "$HOME/hom3engine-js/pc.dir" "$HOME/hom3engine-js/device.dir"
# what this build was made from: the device build's NOTICE (tools/build-device.sh) says it
{
  echo "source: $S ($PINNED)"
  echo "sha256: $FULL (its .c and .h files, one after another)"
  echo "version: ${V:-not stated}"
  echo "compiled: $(for f in $FILES; do basename "$f"; done | tr '\n' ' ')"
} > "$O/SOURCE.txt"
if [ -n "$pcfail" ]; then
  echo "   QUICKJS PC: STOP: $(echo "$pcfail" | cut -c1-150)"
  exit 1
else
  R=$("$O/probe" 2>&1 | tr '\n' ' ')
  echo "   QUICKJS PC: compiled, ran: $R"
  case "$R" in
    *"sum 5050"*"promise 7"*) ;;
    *) echo "   QUICKJS PC: STOP: the probe did not answer as QuickJS should (sum 5050 ... promise 7)"; exit 1 ;;
  esac
  # the engine links these (client/build.rs reads the folder from HOM3_QJS_LIB)
  rm -f "$O/pc/libhom3qjs.a"
  ar rcs "$O/pc/libhom3qjs.a" $(ls "$O"/pc/*.o | grep -v '/probe') && echo "$O/pc" > "$HOME/hom3engine-js/pc.dir"
fi
if [ -n "$devfail" ]; then
  echo "   QUICKJS DEVICE: $(echo "$devfail" | cut -c1-150)"
else
  AR=""
  for a in "$(dirname "$MG")/aarch64-linux-musl-ar" aarch64-linux-gnu-ar llvm-ar; do
    if command -v "$a" > /dev/null 2>&1 || [ -x "$a" ]; then AR="$a"; break; fi
  done
  rm -f "$O/device/libhom3qjs.a"
  if [ -n "$AR" ] && "$AR" rcs "$O/device/libhom3qjs.a" "$O"/device/*.o; then
    echo "$O/device" > "$HOME/hom3engine-js/device.dir"
    echo "   QUICKJS DEVICE: compiled for the device ($(ls "$O"/device/*.o | wc -l) objects, archived with $(basename "$AR"))"
  else
    echo "   QUICKJS DEVICE: compiled, but no archiver for aarch64 (aarch64-linux-gnu-ar) to make its library"
  fi
fi
exit 0
