# For build.sh and musl.sh, which read this in: what pins.txt names, fetched
# and checked, and a part's build with its log. Both set W first, the folder
# for everything that's made on the way.
die() { echo "== STOP: $*" >&2; exit 1; }
pin() {   # NAME FIELD: 2 its version, 3 its SHA-256 or commit, 4 its address
    local v
    v="$(awk -v k="$1" -v n="$2" '$1 == k { print $n; exit }' pins.txt)"
    [ -n "$v" ] || die "pins.txt has no line for $1"
    echo "$v"
}
sha() { sha256sum "$1" | cut -c1-64; }
get_file() {   # NAME: the file, checked. Its path is in GOT
    local want url
    want="$(pin "$1" 3)"; url="$(pin "$1" 4)"
    GOT="$W/get/${url##*/}"
    mkdir -p "$W/get"
    if [ ! -f "$GOT" ]; then
        echo "   $1 $(pin "$1" 2)"
        rm -f "$GOT.partial"
        curl -fsSL --retry 3 -o "$GOT.partial" "$url" || die "$1 could not be fetched from $url (is this computer online?)"
        [ "$(sha "$GOT.partial")" = "$want" ] || die "$url gave a file with the SHA-256 $(sha "$GOT.partial"), and pins.txt has $want. Nothing of it was used"
        mv "$GOT.partial" "$GOT"
    fi
    [ "$(sha "$GOT")" = "$want" ] || die "$GOT isn't the file pins.txt names any more. Move it away and run this again"
}
get_repo() {   # NAME [WHAT...]: the repository at its commit, unchanged, or only WHAT of it. Its path is in GOT
    local want url name=$1
    shift
    want="$(pin "$name" 3)"; url="$(pin "$name" 4)"
    GOT="$W/get/$name-$(pin "$name" 2)"
    mkdir -p "$W/get"
    if [ ! -d "$GOT/.git" ]; then
        echo "   $name $(pin "$name" 2)"
        rm -rf "${GOT:?}.partial"
        git -c init.defaultBranch=main init -q "$GOT.partial"
        git -C "$GOT.partial" config core.autocrlf false
        git -C "$GOT.partial" remote add origin "$url"
        if [ $# -gt 0 ]; then
            git -C "$GOT.partial" config remote.origin.promisor true
            git -C "$GOT.partial" config remote.origin.partialclonefilter blob:none
            git -C "$GOT.partial" sparse-checkout set --no-cone "$@"
        fi
        { git -C "$GOT.partial" fetch -q --depth 1 origin "$want" && git -C "$GOT.partial" -c advice.detachedHead=false checkout -q FETCH_HEAD; } \
            || die "$name could not be fetched from $url (is this computer online?)"
        mv "$GOT.partial" "$GOT"
    fi
    [ "$(git -C "$GOT" rev-parse HEAD)" = "$want" ] || die "$GOT isn't at the commit pins.txt names. Move it away and run this again"
    [ -z "$(git -C "$GOT" status --porcelain --untracked-files=no)" ] || die "$GOT has local changes. Move it away and run this again"
}
logged() {   # NAME COMMAND...: the command, its output in a log of its own. It stops at the first error in it
    local rc log="$W/log/$1.log" what=$1
    shift
    mkdir -p "$W/log"
    set +e
    ( set -euo pipefail; "$@" ) > "$log" 2>&1
    rc=$?
    set -e
    [ "$rc" = 0 ] || { echo >&2; tail -n 15 "$log" | cut -c1-300 >&2; die "$what did not build. All it said is in $log"; }
}
