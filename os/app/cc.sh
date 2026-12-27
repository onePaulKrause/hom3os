#!/bin/sh
# The compiler of Python and its libraries: musl-gcc, with two things of its
# own. Python's build asks what the system it compiles for is called, and
# Ubuntu's compiler says aarch64-linux-gnu. And whatever comes out names the
# folder all this lies in /build. HOM3_MUSL is musl's folder, HOM3_HERE this one
# (build.sh).
for a in "$@"; do
    [ "$a" = "--print-multiarch" ] && { echo aarch64-linux-musl; exit 0; }
done
exec "$HOM3_MUSL/bin/musl-gcc" "-ffile-prefix-map=$HOM3_HERE=/build" "$@"
