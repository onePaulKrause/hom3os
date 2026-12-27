#!/usr/bin/env bash
# HOM3OS for a virtual machine, from what `bash build.sh vm` left:
#
#   bash vm/make.sh NAME.zip            HOM3OS alone
#   bash vm/make.sh NAME.zip STORE      with the program store that app/build.sh made
#
# A file that exists is never written over.
set -euo pipefail
OUT="${1:?which file? bash vm/make.sh NAME.zip}"
STORE="${2:-}"
cd "$(dirname "$0")/.."
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac
MORE=()
if [ -n "$STORE" ]; then
    MORE=(--store "$STORE")
    # the list of the parts in the store goes with it
    LIST="$(dirname "$STORE")/THIRD_PARTY_NOTICES.md"
    [ ! -f "$LIST" ] || MORE+=(--add "THIRD_PARTY_NOTICES-app.md=$LIST")
fi
exec python3 vm/make.py "$OUT" --kernel hom3os-vm.bin "${MORE[@]}" --add LICENSE.txt=../LICENSE.txt --add KNOWN_ISSUES.md=KNOWN_ISSUES.md --add THIRD_PARTY_NOTICES.md=THIRD_PARTY_NOTICES.md
