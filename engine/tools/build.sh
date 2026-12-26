#!/bin/sh
# Every PC check for the native client, in order (Linux, or WSL on Windows). Stops at the first failure.
#   sh tools/build.sh
cd "$(dirname "$0")/.." || exit 1
# what the run needs, named before anything starts (docs/BUILDING.md says how to install it)
MISSING=""
for t in python3 cargo gcc ar openssl; do command -v "$t" >/dev/null 2>&1 || MISSING="$MISSING $t"; done
[ -z "$MISSING" ] || { echo "== STOP: not installed on this PC:$MISSING (docs/BUILDING.md, \"The PC build and every check\")"; exit 1; }
# a port that is free on this PC now, for the stand-in app; and the wait until it answers there
port() { python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
up() { python3 -c 'import socket, sys, time
for _ in range(300):
    try:
        socket.create_connection(("127.0.0.1", int(sys.argv[1])), 1).close()
        sys.exit(0)
    except OSError:
        time.sleep(0.1)
sys.exit(1)' "$1" || echo "   (the stand-in app does not answer on port $1)"; }
echo "== 1/5 audits"
python3 tools/audit.py | tail -1 | sed 's/^/   /'
python3 tools/audit.py > /dev/null || { echo "== STOP: audits failed (python3 tools/audit.py shows which)"; exit 1; }
echo "== 2/5 server self-test"
python3 server/tests/test_views.py | tail -1 | sed 's/^/   /'
# the page runtime (client/js/dom.js: the DOM the app's scripts run against) on app-shaped pages
if command -v node >/dev/null 2>&1; then
  node tools/domtest.js > "$HOME/engine-domtest.log" 2>&1
  tail -1 "$HOME/engine-domtest.log" | sed 's/^/   /'
  grep "^FAIL" "$HOME/engine-domtest.log" | head -5 | sed 's/^/   /'
  tail -1 "$HOME/engine-domtest.log" | grep -q "^DOMTEST PASS" || { echo "== STOP: the page runtime's test failed (the FAIL lines above)"; exit 1; }
else
  echo "   DOMTEST: node is not on this PC; the page runtime is checked where it is"
fi
python3 server/tests/test_views.py > /dev/null || { echo "== STOP: server self-test failed"; exit 1; }
python3 tools/templates_check.py > "$HOME/engine-templates.log" 2>&1 || true
grep "^TEMPLATES\|^PAGE MODE\|^BRIDGE\|^   bridge \|^SHRANK\|^INVENTORY\|^   inv \|^UPLOADS" "$HOME/engine-templates.log" | sed 's/^/   /'; grep "^   FAIL" "$HOME/engine-templates.log" | head -5
python3 tools/layoutcheck.py > "$HOME/engine-layout.log" 2>&1 || true
grep "^LAYOUT REFERENCE" "$HOME/engine-layout.log" | sed 's/^/   /'
echo "== 3/5 build the client for the PC"
( cd client && cargo build --release ) > "$HOME/engine-build.log" 2>&1
BIN=client/target/release/hom3nfe
if [ ! -x "$BIN" ] || grep -q "^error" "$HOME/engine-build.log"; then
  echo "== STOP: the build failed. The first error:"
  if grep -q "^error" "$HOME/engine-build.log"; then
    grep -m1 -A16 "^error" "$HOME/engine-build.log" | sed 's/^/   /'
  else
    tail -8 "$HOME/engine-build.log" | sed 's/^/   /'
  fi
  exit 1
fi
echo "   built $BIN ($(grep '^warning' "$HOME/engine-build.log" | grep -vc 'generated [0-9]* warning') warnings)"
grep -A1 '^warning' "$HOME/engine-build.log" | grep -v '^--$' | grep -v 'generated [0-9]* warning' | paste - - | head -4 | sed 's/^/     /' 
sh tools/quickjs.sh || { echo "== STOP: the engine would have no JavaScript (the QUICKJS line above says why)"; exit 1; }
# the engine with the JavaScript engine (QuickJS) built above; every check after this runs on
# that engine, and a build without it stops here (the board must never get one)
QJ=$(cat "$HOME/hom3engine-js/pc.dir" 2>/dev/null)
JS=0
if [ -n "$QJ" ] && [ -f "$QJ/libhom3qjs.a" ]; then
  ( cd client && HOM3_QJS_LIB="$QJ" cargo build --release ) > "$HOME/engine-build-js.log" 2>&1
  if [ $? -eq 0 ] && ! grep -q "^error" "$HOME/engine-build-js.log"; then
    JS=1
    echo "   JavaScript: the engine runs the app's scripts with QuickJS ($(grep '^warning' "$HOME/engine-build-js.log" | grep -vc 'generated [0-9]* warning') warnings)"
    grep -A1 '^warning' "$HOME/engine-build-js.log" | grep -v '^--$' | grep -v 'generated [0-9]* warning' | paste - - | head -4 | sed 's/^/     /'
  else
    echo "   JavaScript: the engine did not build with QuickJS; the first error:"
    grep -m1 -A12 "^error" "$HOME/engine-build-js.log" | sed 's/^/     /'
    echo "== STOP: the engine would have no JavaScript"
    exit 1
  fi
else
  echo "== STOP: the engine would have no JavaScript (no QuickJS library for this PC)"
  exit 1
fi
echo "== 4/5 pixels: the Rust client against the model, with the TrueType fonts"
python3 tools/compare.py "$BIN" /tmp/engine-cmp > "$HOME/engine-pixels.log" 2>&1
tail -1 "$HOME/engine-pixels.log" | sed 's/^/   /'
grep -q "^PIXELS MATCH" "$HOME/engine-pixels.log" || { echo "== STOP: pixels differ (cat ~/engine-pixels.log)"; exit 1; }
printf '{"fields": {"callsign": "Deck one"}, "focus": "callsign"}' > /tmp/engine-blit-kb.json
printf '{}' > /tmp/engine-blit-none.json
BL=0; BN=0
for c in "dashboard.json none 0 40" "dashboard.json none 337 250" "page_styled.json none 300 120" "page_styled.json none 120 600" \
         "page_form.json kb 0 90" "page_form.json kb 90 30" "page_runs.json none 0 3" \
         "page_pinned.json none 0 40" "page_pinned.json none 300 120" "page_backdrop.json none 0 40"; do
  set -- $c
  BN=$((BN + 1))
  HOM3_FONTS="$(pwd)/fonts" HOM3_IMAGES="$(pwd)/fixtures/images" "$BIN" blitcheck "fixtures/$1" "/tmp/engine-blit-$2.json" "$3" "$4" >> "$HOME/engine-pixels.log" 2>&1 || BL=$((BL + 1))
done
[ "$BL" -eq 0 ] || { echo "== STOP: the scroll blit differs from a full render in $BL of $BN cases (tail ~/engine-pixels.log)"; exit 1; }
echo "   BLIT EXACT ($BN scrolls)"
# a page's own background fixed to the screen stays still while the page scrolls over it
python3 tools/backdropcheck.py "$BIN" /tmp/engine-backdrop >> "$HOME/engine-pixels.log" 2>&1 || { echo "== STOP: a fixed background moved with its page (tail ~/engine-pixels.log)"; exit 1; }
grep "^BACKDROP" "$HOME/engine-pixels.log" | tail -1 | sed 's/^/   /'
# a page's text as a browser sets it (docs/REFERENCE.md "Text as a browser sets it"): widths against
# the ones Chromium laid out (fixtures/text)
HOM3_FONTS="$(pwd)/fonts" "$BIN" textcheck fixtures/text/widths.tsv > "$HOME/engine-text.log" 2>&1
RC=$?
grep "^TEXT " "$HOME/engine-text.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: text widths differ from the browser's; these lines say what:"; grep "FAIL" "$HOME/engine-text.log" | head -5; exit 1; }
python3 tools/htmlcheck.py "$BIN" > "$HOME/engine-html.log" 2>&1 || { echo "== STOP: the engine's HTML trees differ from the server module's (cat ~/engine-html.log)"; exit 1; }
grep "^HTML TREES" "$HOME/engine-html.log" | sed 's/^/   /'
python3 tools/csscheck.py "$BIN" > "$HOME/engine-css.log" 2>&1 || true
grep "^CSS " "$HOME/engine-css.log" | sed 's/^/   /'; grep "^DIFF\|^FAIL" "$HOME/engine-css.log" | head -3 | sed 's/^/   /'
HOM3_FONTS="$(pwd)/fonts" python3 tools/layoutcheck.py "$BIN" > "$HOME/engine-layoutport.log" 2>&1 || true
grep "^LAYOUT MATCH\|^LAYOUT DIFFER\|^LAYOUT heights" "$HOME/engine-layoutport.log" | sed 's/^/   /'; grep "^DIFF\|^BOX\|^HEIGHT" "$HOME/engine-layoutport.log" | head -16 | sed 's/^/   /'
# boxes sized by what is in them, flexible rows, inline boxes: across the page where Chromium has
# them (fixtures/fit.txt)
HOM3_FONTS="$(pwd)/fonts" python3 tools/fitcheck.py "$BIN" > "$HOME/engine-fit.log" 2>&1
RC=$?
tail -1 "$HOME/engine-fit.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: boxes are not as wide as the browser has them; these lines say what:"; head -5 "$HOME/engine-fit.log"; exit 1; }
# drawing in 3D (WebGL, drawn by the engine itself): its arithmetic against double precision, then
# the recorded scenes (fixtures/gl): shaders that check themselves, and pictures against
# the ones a browser drew of the same calls
"$BIN" glmath > "$HOME/engine-gl.log" 2>&1
RC=$?
"$BIN" glcheck fixtures/gl >> "$HOME/engine-gl.log" 2>&1 || RC=1
grep "^GLMATH\|^GL " "$HOME/engine-gl.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: the 3D drawing fails its checks; these lines say what:"; grep "OVER\|^glmath exact\|^glcheck FAIL" "$HOME/engine-gl.log" | head -6; exit 1; }
echo "== 5/5 the client against the stand-in app (door, session, regions, forms, refusals)"
python3 tools/mockapp.py --check "$(port)" > /tmp/engine-mockcheck.txt 2>&1
sed 's/^/   /' /tmp/engine-mockcheck.txt
grep -q "^MOCK CHECK PASS" /tmp/engine-mockcheck.txt || { echo "== STOP: the stand-in app itself fails its route check"; exit 1; }
P=$(port)
python3 tools/mockapp.py "$P" > /dev/null 2>&1 &
MP=$!
up "$P"
HOM3_FONTS="$(pwd)/fonts" HOM3_MEDIA="$(pwd)/fixtures/media" "$BIN" script "$P" tools/flow.txt /tmp/engine-flow > "$HOME/engine-flow.log" 2>&1
RC=$?
tail -1 "$HOME/engine-flow.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { kill "$MP" 2>/dev/null; echo "== STOP: flow failed; these lines say what:"; grep "^FAIL" "$HOME/engine-flow.log" | head -5; exit 1; }
# every board's screens (one engine for all; docs/REFERENCE.md "Boards"): the choice of screen, the mouse's
# dot and the panel's places on a monitor, then the same flow drawn on each monitor size a board
# may have, at the scale the engine gives it (its scroll check left out: on a big monitor the
# stand-in's page fits without scrolling)
"$BIN" screencheck > "$HOME/engine-screen.log" 2>&1
RC=$?
grep -v "^scroll_gt" tools/flow.txt > "$HOME/engine-flow-monitor.txt"
: > "$HOME/engine-flow-monitor.log"
MONS=""
for M in 1360x768 1920x1080 2560x1440 3840x2160; do
  HOM3_MONITOR="$M" HOM3_FONTS="$(pwd)/fonts" HOM3_MEDIA="$(pwd)/fixtures/media" "$BIN" script "$P" "$HOME/engine-flow-monitor.txt" "/tmp/engine-flow-$M" > "$HOME/engine-flow-$M.log" 2>&1 || RC=1
  grep "FAIL" "$HOME/engine-flow-$M.log" | sed "s/^/$M: /" >> "$HOME/engine-flow-monitor.log"
  N=$(tail -1 "$HOME/engine-flow-$M.log" | sed -n 's/^SCRIPT PASS (\([0-9]*\) checks)/\1/p')
  MONS="$MONS $M"
done
kill "$MP" 2>/dev/null
grep "^SCREEN" "$HOME/engine-screen.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] && echo "   MONITORS PASS ($N checks on each of$MONS)"
[ "$RC" -eq 0 ] || { echo "== STOP: a screen fails; these lines say what:"; grep "FAIL" "$HOME/engine-screen.log" "$HOME/engine-flow-monitor.log" | head -5; exit 1; }
# the web window (docs/REFERENCE.md "The web window"): its cryptography and certificate rules against the
# standards' own vectors, its TLS against OpenSSL (Python's ssl, servers on this PC only), then
# the window itself against test sites on this PC, opened by the stand-in app's Portal. The test
# certificates, their keys and the signatures are made here, new for every run: no key is kept in
# this folder, and nothing but these checks trusts them
WC=/tmp/engine-webcerts
rm -rf "$WC"
sh tools/mkwebfixtures.sh "$WC" > "$HOME/engine-webcerts.log" 2>&1 || { echo "== STOP: openssl did not make the test certificates (cat ~/engine-webcerts.log)"; exit 1; }
echo "   TEST CERTIFICATES made ($(openssl version | cut -d' ' -f1,2))"
"$BIN" cryptocheck "$WC" > "$HOME/engine-crypto.log" 2>&1
RC=$?
grep "^CRYPTO" "$HOME/engine-crypto.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: the web window's cryptography fails; these lines say what:"; grep "FAIL" "$HOME/engine-crypto.log" | head -5; exit 1; }
python3 tools/tlscheck.py "$BIN" "$WC" > "$HOME/engine-tls.log" 2>&1
RC=$?
grep "^TLS " "$HOME/engine-tls.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: TLS with OpenSSL fails; these lines say what:"; grep "^FAIL" "$HOME/engine-tls.log" | head -5; exit 1; }
WD=/tmp/engine-web
rm -rf "$WD"
mkdir -p "$WD/downloads"
python3 tools/websrv.py "$WD/ports" "$WC" > "$HOME/engine-websrv.log" 2>&1 &
WP=$!
for i in $(seq 1 100); do [ -s "$WD/ports" ] && break; sleep 0.3; done
WA=$(cut -d' ' -f1 "$WD/ports")
WB=$(cut -d' ' -f2 "$WD/ports")
P=$(port)
HOM3_WEB_START=https://site.test/ HOM3_WEB_DOWNLOADS="$WD/downloads" python3 tools/mockapp.py "$P" > /dev/null 2>&1 &
MP=$!
up "$P"
HOM3_FONTS="$(pwd)/fonts" HOM3_WEB_ROOTS="$WC/roots.pem" \
  HOM3_WEB_HOSTS="site.test=127.0.0.1:$WA,www.site.test=127.0.0.1:$WA,wrong.test=127.0.0.1:$WA,plain.test=127.0.0.1:$WB" \
  "$BIN" script "$P" tools/flow_web.txt "$WD" > "$HOME/engine-web.log" 2>&1
RC=$?
kill "$WP" "$MP" 2>/dev/null
tail -1 "$HOME/engine-web.log" | sed 's/^SCRIPT /WEB /; s/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: the web window failed; these lines say what:"; grep "^FAIL" "$HOME/engine-web.log" | head -5; exit 1; }
# what a page from the web cannot do to the engine: pages and stylesheets nested, grown or
# multiplied without end, exponential selectors (webguard.rs), on half the board's stack
HOM3_FONTS="$(pwd)/fonts" "$BIN" webguards > "$HOME/engine-guards.log" 2>&1
RC=$?
grep "^WEB GUARDS" "$HOME/engine-guards.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: a page from the web can harm the engine; these lines say what:"; grep -E "FAIL|overflow|panicked" "$HOME/engine-guards.log" | head -5; exit 1; }
# sound (docs/REFERENCE.md "Sound"): the engine's Web Audio and its decoding of sound files held to
# Chromium's own (fixtures/audio), then what plays: pages' live sound through the mixer, the
# device as the mixer uses it, and the device's thread (a stand-in for the device: nothing is
# heard on the PC)
"$BIN" audiocheck fixtures/audio > "$HOME/engine-audio.log" 2>&1
RC=$?
grep "^AUDIO" "$HOME/engine-audio.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: sound fails its checks; these lines say what:"; grep "FAIL" "$HOME/engine-audio.log" | head -6; exit 1; }
# game packs (docs/REFERENCE.md "Games"): the WebAssembly interpreter's answers held to V8's, damaged and
# wrong packs refused, the checks' own game played through every call, the GAMES screen driven
HOM3_FONTS="$(pwd)/fonts" "$BIN" gamescheck fixtures/games > "$HOME/engine-games.log" 2>&1
RC=$?
grep "^GAMES" "$HOME/engine-games.log" | sed 's/^/   /'
[ "$RC" -eq 0 ] || { echo "== STOP: games fail their checks; these lines say what:"; grep "FAIL\|DIFF" "$HOME/engine-games.log" | head -6; exit 1; }
# pages that run their own scripts (the engine with QuickJS): this repository's own test pages, then every
# page of the app's source tree (read only, when HOM3_DEVTREE names it) drawn with empty data
if [ "$JS" = 1 ]; then
  python3 tools/pagecheck.py "$BIN" own > "$HOME/engine-pagejs.log" 2>&1
  RC=$?
  tail -1 "$HOME/engine-pagejs.log" | sed 's/^/   /'
  [ "$RC" -eq 0 ] || { echo "== STOP: page scripts failed; these lines say what:"; grep "^FAIL" "$HOME/engine-pagejs.log" | head -5; exit 1; }
  python3 tools/pagecheck.py "$BIN" app > "$HOME/engine-apppages.log" 2>&1
  RC=$?
  sed -n '/^APP PAGES/,/^$/p' "$HOME/engine-apppages.log" | grep -v '^$' | head -9 | sed 's/^/   /'
  [ "$RC" -eq 0 ] || { echo "== STOP: the engine stopped on a page of the app; the lines above say where"; exit 1; }
else
  echo "== STOP: page scripts were not checked (the engine has no JavaScript)"
  exit 1
fi
echo "== ALL PC CHECKS PASS"
