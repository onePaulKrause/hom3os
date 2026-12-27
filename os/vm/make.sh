#!/usr/bin/env bash
# HOM3OS for a virtual machine, from what `bash build.sh vm` left:
#
#   bash vm/make.sh NAME.zip            HOM3OS alone
#   bash vm/make.sh NAME.zip STORE      with a program store, as on a card
#
# A file that exists is never written over.
set -euo pipefail
OUT="${1:?which file? bash vm/make.sh NAME.zip}"
STORE="${2:-}"
cd "$(dirname "$0")/.."
case "$OUT" in /*) ;; *) OUT="$PWD/$OUT" ;; esac
exec python3 vm/make.py "$OUT" --kernel hom3os-vm.bin ${STORE:+--store "$STORE"} --add LICENSE.txt=../LICENSE.txt --add KNOWN_ISSUES.md=KNOWN_ISSUES.md --add THIRD_PARTY_NOTICES.md=THIRD_PARTY_NOTICES.md
