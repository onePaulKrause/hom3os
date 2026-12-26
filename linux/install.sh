#!/usr/bin/env bash
# HOM3 Linux out of a running Armbian: the files in files/ go to their places,
# their services are switched on, and this Linux takes HOM3's name.
#
#   sudo bash install.sh
#
# For Armbian's Ubuntu with its 6.1 vendor kernel, on the Orange Pi 5
# Plus, on the Forlinx OK3588-C, or in HOM3OS's window. It fetches nothing and
# deletes nothing. A file it replaces stays beside the new one as
# NAME.prev-MMDD-HHMM: copying that one back undoes it. What is there already
# and the same stays untouched, so it can be run again at any time.
set -u
cd "$(dirname "$0")" || exit 1
R=${HOM3_ROOT:-}                    # another root to write into, with nothing switched on there
STAMP=$(date +%m%d-%H%M)
die() { echo "== STOP: $*"; exit 1; }
[ -n "$R" ] || [ "$(id -u)" = 0 ] || die "run it with sudo"
[ -d files ] || die "no files/ beside this script"

# ---- the board, by its own device tree
board_of() {
    local dt=${HOM3_DT:-/proc/device-tree} m c
    m=$(tr -d '\000' 2> /dev/null < "$dt/model" || true)
    case "$m" in *"inside HOM3OS"*) echo window; return 0 ;; esac
    c=" $(tr '\000' ' ' 2> /dev/null < "$dt/compatible" || true) "
    case "$c" in
        *" forlinx,ok3588-c "*) echo ok3588c ;;
        *" rockchip,rk3588-orangepi-5-plus "* | *" xunlong,orangepi-5-plus "*) echo opi5plus ;;
        *) echo other ;;
    esac
}
BOARD=$(board_of)
case "$BOARD" in
    opi5plus) echo "board: the Orange Pi 5 Plus" ;;
    ok3588c) echo "board: the Forlinx OK3588-C" ;;
    window) echo "board: HOM3OS's window" ;;
    *) die "this board isn't one HOM3 Linux runs on yet. For yours, add its name to board_of in this script" ;;
esac
[ -f "$R/etc/armbian-release" ] || die "this Linux isn't Armbian (it has no /etc/armbian-release): nothing was changed"

# ---- the files, each at its place
fresh() {                           # a name that is free: an older copy is never written over
    local n="$1" i=2
    while [ -e "$n" ]; do n="$1-$i"; i=$((i + 1)); done
    echo "$n"
}
NEW=0
SAME=0
while IFS= read -r f; do
    case "$f" in
        # the touch panel's: only where one can be plugged in
        *hom3-panel-backlight* | *hom3-screens-check*) [ "$BOARD" = opi5plus ] || continue ;;
    esac
    case "$f" in
        usr/local/sbin/* | etc/update-motd.d/*) MODE=755 ;;
        *) MODE=644 ;;
    esac
    if cmp -s "files/$f" "$R/$f"; then
        SAME=$((SAME + 1))
        continue
    fi
    mkdir -p "$(dirname "$R/$f")" || die "no folder for /$f"
    if [ -e "$R/$f" ]; then
        cp -p "$R/$f" "$(fresh "$R/$f.prev-$STAMP")" || die "/$f could not be kept beside itself: it stays as it is"
    fi
    if ! { cp "files/$f" "$R/$f.hom3-new" && chmod "$MODE" "$R/$f.hom3-new" && mv -f "$R/$f.hom3-new" "$R/$f"; } || ! cmp -s "files/$f" "$R/$f"; then
        die "/$f does not read back as written"
    fi
    NEW=$((NEW + 1))
done < <(cd files && find . -type f | sed 's|^\./||' | sort)
echo "files: $NEW put in place, $SAME there already"

# ---- the name of this Linux and of the machine
HOM3_ROOT="$R" python3 "$R/usr/local/sbin/hom3-identity" || echo "name: hom3-identity did not finish (its line above says why); nothing else needs it"
if [ -z "$R" ] && command -v gtk-update-icon-cache > /dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor > /dev/null 2>&1 || true
fi
# /etc/hosts: hom3 beside Armbian's name (add) before the change, Armbian's
# name out (drop) after it, so that sudo finds the machine's name at any moment
hosts_edit() {
    python3 - "$R/etc/hosts" "$AB" hom3 "$1" << 'HOSTS'
import sys
path, old, new, mode = sys.argv[1:5]
try:
    text = open(path).read()
except OSError:
    text = ""
lines = text.split("\n")
if lines and lines[-1] == "":
    lines.pop()
out = []
for ln in lines:
    body, mark, rest = ln.partition("#")
    f = body.split()
    if len(f) >= 2 and old in f[1:]:
        names = f[1:]
        if mode == "add" and new not in names:
            names.insert(names.index(old), new)
        elif mode == "drop":
            names = [n for n in names if n != old]
            if new not in names:
                names.insert(0, new)
        ln = f[0] + "\t" + " ".join(names) + ((" #" + rest) if mark else "")
    out.append(ln)
if not any(new in l.partition("#")[0].split()[1:] for l in out):
    at = next((i + 1 for i, l in enumerate(out) if l.partition("#")[0].split()[:1] == ["127.0.0.1"]), 0)
    out.insert(at, "127.0.1.1\t" + new)
body = "\n".join(out) + "\n"
if body != text:
    open(path, "w").write(body)
HOSTS
}
HN=$(tr -d ' \t\r\n' 2> /dev/null < "$R/etc/hostname" || true)
AB=$(sed -n 's/^BOARD=//p' "$R/etc/armbian-release" | head -1 | tr -d '" ')
if [ "$HN" = hom3 ]; then
    echo "machine name: hom3"
elif [ -n "$HN" ] && [ "$HN" != "$AB" ]; then
    echo "machine name: $HN (you chose it: it stays)"
else
    for f in hosts hostname; do
        if [ -f "$R/etc/$f" ]; then cp -p "$R/etc/$f" "$(fresh "$R/etc/$f.prev-$STAMP")"; fi
    done
    hosts_edit add
    if [ -z "$R" ]; then hostnamectl hostname hom3 > /dev/null 2>&1 || hostnamectl set-hostname hom3 > /dev/null 2>&1 || true; fi
    if [ "$(tr -d ' \t\r\n' 2> /dev/null < "$R/etc/hostname")" != hom3 ]; then printf 'hom3\n' > "$R/etc/hostname"; fi
    hosts_edit drop
    echo "machine name: hom3 (it was ${HN:-not set}); the login says so from the next start"
fi

# ---- the services
if [ -n "$R" ]; then
    echo "== done: the files are under $R; switch the services on from inside it (README.md names them)"
    exit 0
fi
systemctl daemon-reload || die "systemd did not answer: the files are in place, the services are not on"
UNITS="hom3-desktop.service hom3-clock.service hom3-usb.service"
[ "$BOARD" = opi5plus ] && UNITS="$UNITS hom3-panel-backlight.service hom3-screens-check.timer"
for u in $UNITS; do
    if systemctl enable "$u" > /dev/null 2>&1; then echo "service: $u, from the next start"; else echo "service: $u could NOT be switched on"; fi
done
# Armbian asks for a login on the FIQ debugger's console at every start. Where
# that console doesn't exist, the start waited 90 seconds for it. Now the login
# comes when the console does (60-hom3-fiq-console.rules).
if [ "$(systemctl is-enabled serial-getty@ttyFIQ0.service 2> /dev/null)" = enabled ]; then
    systemctl disable serial-getty@ttyFIQ0.service > /dev/null 2>&1 && echo "service: the FIQ console's login starts when that console is there"
fi
# Services that hold the start back, or have nothing to do on this board. One
# comes back with: sudo systemctl unmask NAME
for u in NetworkManager-wait-online.service fwupd.service fwupd-refresh.service fwupd-refresh.timer ModemManager.service apport.service; do
    [ "$(systemctl is-enabled "$u" 2> /dev/null)" = masked ] && continue
    systemctl mask "$u" > /dev/null 2>&1 && echo "service: $u switched off (sudo systemctl unmask $u brings it back)"
done
echo "== done: restart to see it: sudo reboot"
