#!/bin/sh
# Optional: the web window against real sites. This goes on the internet from this PC (nothing
# else here does): the engine's own TLS, certificate checks and
# layout meet real servers. One line per site; pictures in /tmp/engine-real.
#     sh tools/webreal.sh [more addresses...]     (from the repository's top folder)
BIN=client/target/release/hom3nfe
[ -x "$BIN" ] || { echo "== STOP: run sh tools/build.sh first (it builds the engine)"; exit 1; }
OUT=/tmp/engine-real
mkdir -p "$OUT"
N=0; OKS=0
for U in https://example.com/ https://www.wikipedia.org/ https://en.wikipedia.org/wiki/Web_browser https://letsencrypt.org/ \
         https://www.mozilla.org/ https://github.com/ https://hom3.org/ https://www.gnu.org/ https://text.npr.org/ \
         https://lite.cnn.com/ https://news.ycombinator.com/ http://neverssl.com/ "$@"; do
  N=$((N + 1))
  LINE=$(HOM3_FONTS="$(pwd)/fonts" "$BIN" webshot "$U" "$OUT/site$N.png" 2>/dev/null | tail -1)
  case "$LINE" in OK*) OKS=$((OKS + 1));; esac
  echo "   $N. $LINE"
done
echo "== REAL SITES: $OKS of $N opened (pictures: $OUT/site1.png ...)"
