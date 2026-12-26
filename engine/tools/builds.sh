#!/bin/sh
# Engine device builds on this PC: list them, or choose which one HOM3OS's image build takes.
# Never deletes or changes a build; only the ~/hom3engine-out link moves.
#   sh tools/builds.sh            list (the active one marked *)
#   sh tools/builds.sh use ID     make build ID active
#   sh tools/builds.sh back       make the build before the active one active
D="$HOME/hom3engine-builds"
[ -d "$D" ] || { echo "no builds yet (sh tools/build-device.sh makes one)"; exit 0; }
CUR=""
[ -L "$HOME/hom3engine-out" ] && CUR=$(basename "$(readlink "$HOME/hom3engine-out")")
case "$1" in
  "")
    for b in $(ls "$D"); do
      m=" "; [ "$b" = "$CUR" ] && m="*"
      if [ ! -f "$D/$b/SHA256SUMS" ]; then ok="no checksum file"
      elif ( cd "$D/$b" && sha256sum -c SHA256SUMS > /dev/null 2>&1 ); then ok="checksums ok"
      else ok="CHECKSUMS DO NOT MATCH"; fi
      echo "$m $b  ($ok)"
    done ;;
  use)
    [ -n "$2" ] && [ -d "$D/$2" ] || { echo "== STOP: no build $2 (sh tools/builds.sh lists them)"; exit 1; }
    ( cd "$D/$2" && sha256sum -c SHA256SUMS > /dev/null 2>&1 ) || { echo "== STOP: $2 fails its checksums; not used"; exit 1; }
    ln -sfn "$D/$2" "$HOME/hom3engine-out"
    echo "== active now: $2 (the next HOM3OS image build takes it)" ;;
  back)
    PREV=""
    for b in $(ls "$D"); do
      [ "$b" = "$CUR" ] && break
      PREV="$b"
    done
    [ -n "$PREV" ] || { echo "== STOP: no build before $CUR"; exit 1; }
    exec sh "$0" use "$PREV" ;;
  *) echo "usage: sh tools/builds.sh [use ID | back]"; exit 2 ;;
esac
