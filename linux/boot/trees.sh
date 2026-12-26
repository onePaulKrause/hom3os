#!/usr/bin/env bash
# The device trees HOM3OS starts HOM3 Linux with on the Orange Pi 5 Plus, made
# from the one Armbian itself starts with there:
#
#   bash boot/trees.sh ARMBIAN.dtb OUT [panel.txt]
#
#   OUT/hom3li.dtb    the touch panel and its backlight off: HOM3 Linux on the
#                     monitor alone
#   OUT/hom3live.dtb  the panel as HOM3OS leaves it: powered, out of reset,
#                     lit, its settings sent. This tree gives Linux no line to
#                     reset it with and no settings to send, so Linux only
#                     sends its picture. HOM3OS picks this tree when it has a
#                     panel running. Made only when ARMBIAN.dtb describes a
#                     panel at /dsi@fde30000/panel@0
#
# ARMBIAN.dtb is /boot/dtb/rockchip/rk3588-orangepi-5-plus.dtb, with the
# overlays your Armbian uses merged in (fdtoverlay). panel.txt is the panel's
# description that HOM3OS reads from the card too: its timing comes from there.
# The one that comes with HOM3OS's source describes no panel; with such a file
# only the tree for the monitor is made.
# Needs the package device-tree-compiler. ARMBIAN.dtb itself is only read.
set -u
die() { echo "== STOP: $*"; exit 1; }
[ $# -ge 2 ] || { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; exit 2; }
IN=$1
OUT=$2
PT=${3:-$(cd "$(dirname "$0")" && pwd)/../../os/boards/orange-pi-5-plus/panel.txt}
for t in fdtget fdtput dtc; do command -v "$t" > /dev/null 2>&1 || die "no $t: sudo apt install device-tree-compiler"; done
[ -f "$IN" ] || die "no such file: $IN"
mkdir -p "$OUT" || die "no folder $OUT"
DSI=/dsi@fde30000
P=$DSI/panel@0
W=$(mktemp -d) || die "no room for a working copy"
trap 'rm -rf "$W"' EXIT
sound() { dtc -I dtb -O dtb -o /dev/null "$1" 2> /dev/null; }
there() { fdtget "$1" "$2" "$3" > /dev/null 2>&1; }

# ---- both trees: the machine's name, and two reservations for a boot logo
# that no boot loader here shows ("failed to reserve memory" at every start)
A=$W/base.dtb
cp "$IN" "$A" || die "$IN could not be read"
fdtget -t s "$A" $DSI compatible > /dev/null 2>&1 || die "$IN has no $DSI: it isn't the tree of Armbian's vendor kernel for this board"
fdtput -t s "$A" / model HOM3 || die "the name could not be written"
for n in drm-logo@0 drm-cubic-lut@0; do
    if there "$A" "/reserved-memory/$n" reg; then fdtput -t s "$A" "/reserved-memory/$n" status disabled || die "$n stayed on"; fi
done

# ---- the monitor alone
M=$W/hom3li.dtb
cp "$A" "$M"
fdtput -t s "$M" $DSI status disabled || die "the panel's output stayed on"
if there "$M" /backlight compatible; then fdtput -t s "$M" /backlight status disabled || die "the backlight stayed on"; fi
[ "$(fdtget -t s "$M" $DSI status)" = disabled ] && sound "$M" || die "the tree for the monitor doesn't check out"

# ---- the panel, running already
L=$W/hom3live.dtb
live() {
    local n v T=$P/display-timings/timing0
    fdtput -t s "$L" $DSI status okay || return 1
    if there "$L" /backlight compatible; then fdtput -t s "$L" /backlight status okay || return 1; fi
    # HOM3OS never switched this display port's IOMMU on: there is nothing to
    # reset in it, and Linux's reset of it timed out under a running picture
    if there "$L" /iommu@fdd97e00 compatible; then fdtput -t s "$L" /iommu@fdd97e00 rockchip,disable-mmu-reset "" || return 1; fi
    # the vendor kernel's panel-simple streams to it; a driver of the panel's
    # own would want its lines and set it up again
    fdtput -t s "$L" $P compatible simple-panel-dsi || return 1
    for n in reset-gpios enable-gpios panel-init-sequence panel-exit-sequence; do
        if there "$L" $P $n; then fdtput -d "$L" $P $n || return 1; fi
    done
    for n in prepare-delay-ms reset-delay-ms init-delay-ms enable-delay-ms unprepare-delay-ms disable-delay-ms; do
        fdtput -t i "$L" $P $n 0 || return 1
    done
    # video in bursts, commands at low power; 24 bits a pixel, 8 of each color
    fdtput -t i "$L" $P dsi,flags 2051 && fdtput -t i "$L" $P dsi,format 0 && fdtput -t i "$L" $P dsi,lanes "$LANES" || return 1
    fdtput -t i "$L" $P bpc 8 && fdtput -t i "$L" $P bus-format 4106 || return 1
    fdtput -t i "$L" $P width-mm 108 && fdtput -t i "$L" $P height-mm 172 || return 1
    there "$L" $T hactive || fdtput -p -c "$L" $T || return 1
    set -- clock-frequency $((CLOCK * 1000)) hactive "$HA" hfront-porch "$HF" hsync-len "$HS" hback-porch "$HB" \
        vactive "$VA" vfront-porch "$VF" vsync-len "$VS" vback-porch "$VB" hsync-active 0 vsync-active 0 de-active 0 pixelclk-active 0
    while [ $# -gt 1 ]; do
        n=$1; v=$2; shift 2
        fdtput -t i "$L" $T "$n" "$v" || return 1
    done
    [ "$(fdtget -t s "$L" $DSI status)" = okay ] && [ "$(fdtget -t s "$L" $P compatible)" = simple-panel-dsi ] || return 1
    ! there "$L" $P reset-gpios && ! there "$L" $P panel-init-sequence && [ "$(fdtget -t i "$L" $T hactive)" = "$HA" ] && sound "$L"
}
HAVE=""
NONE="$IN describes no panel"
if there "$A" $P compatible; then
    [ -f "$PT" ] || die "no $PT (the third argument): the panel's timing is in it"
    line() { sed -n "s/^$1[ \t][ \t]*//p" "$PT" | head -1; }
    CLOCK=$(line clock); LANES=$(line lanes)
    read -r HA HF HS HB <<< "$(line across)"
    read -r VA VF VS VB <<< "$(line down)"
    if [ -z "$CLOCK$LANES${HA:-}${VA:-}" ]; then
        NONE="$PT describes no panel"
    else
        for v in "$CLOCK" "$LANES" "$HA" "$HF" "$HS" "${HB:-}" "$VA" "$VF" "$VS" "${VB:-}"; do
            case "$v" in "" | *[!0-9]*) die "$PT doesn't say the panel's clock, lanes, across and down in whole numbers" ;; esac
        done
        cp "$A" "$L"
        live || die "the tree for the running panel doesn't check out"
        HAVE=yes
    fi
fi

# ---- out, each read back
for f in hom3li.dtb ${HAVE:+hom3live.dtb}; do
    [ ! -e "$OUT/$f" ] || die "$OUT/$f is there already: nothing is written over"
done
for f in hom3li.dtb ${HAVE:+hom3live.dtb}; do
    cp "$W/$f" "$OUT/$f" && cmp -s "$W/$f" "$OUT/$f" || die "$OUT/$f does not read back as written"
    echo "== $OUT/$f ($(stat -c %s "$OUT/$f") bytes)"
done
[ -n "$HAVE" ] || echo "== no hom3live.dtb: $NONE"
