# linux: HOM3 Linux

HOM3 Linux is [Armbian](https://www.armbian.com), the kind built on Ubuntu, with Rockchip's 6.1 kernel, set up
to live beside HOM3OS on one card. It's there for what HOM3OS doesn't do itself: a network, a desktop, other people's
programs. Armbian isn't in this folder. What HOM3 adds to it is.

It runs in two ways:

- **In a window.** HOM3OS and the app go on, and Linux is a guest beside them. HOM3OS gives it memory, processor
  cores, its own part of the card, a screen, keyboard, mouse and touch, and any USB device you hand over.
- **On the whole machine.** HOM3OS starts it and ends. Switch the board off and on, and HOM3OS is back.

**It isn't on alpha 1's image yet,** and the build of a card that has it isn't here yet either. HOM3's own cards
were made from an Armbian that had been set up by hand. The build will start from Armbian's own image.

## What is in here

| Where | What it holds |
|---|---|
| `files/` | The files HOM3 Linux has beside Armbian's, each at its place. One is the HOM3 mark, a trademark of HOM3 Technologies LLC |
| `install.sh` | Puts them into a running Armbian and switches their services on |
| `boot/trees.sh` | Makes the two device trees HOM3OS starts HOM3 Linux with on the Orange Pi 5 Plus |
| `kernel/` | Builds the kernel for the window: Armbian's, with the window's drivers built in |
| `boards/forlinx-ok3588-c/` | HOM3's device tree for that board, for HOM3OS and for HOM3 Linux |
| `KNOWN_ISSUES.md` | What doesn't work yet |
| `THIRD_PARTY_NOTICES.md` | The parts made by others |

What the files do:

| File | What it does |
|---|---|
| `hom3-desktop` | Offers the desktop you picked in HOM3OS (GNOME or KDE Plasma) first at the login |
| `hom3-clock` | Moves the clock up to the time HOM3OS hands over. The board may have no battery for its own |
| `hom3-usb` | In the window: carries the USB devices HOM3OS hands over to Linux's own drivers |
| `hom3-screens-check` | With a touch panel: looks 40 seconds in whether the panel took the picture. If not, the login goes to the monitor |
| `hom3-panel-backlight` | With a touch panel: its light is never left off after a start |
| `hom3-identity` | Names this system HOM3 Linux, after every package update too |
| `hom3-wifi` | A command: joins a Wi-Fi network through a USB dongle, and `off` switches the radio off |
| `hom3-kde-install` | A command: adds KDE Plasma beside GNOME |

## Put it into an Armbian

On an Orange Pi 5 Plus that runs Armbian's Ubuntu with the vendor kernel:

    sudo apt install -y git
    git clone https://github.com/onePaulKrause/hom3os
    cd hom3os/linux
    sudo bash install.sh
    sudo reboot

It downloads nothing and deletes nothing. A file it replaces stays beside the new one as
`NAME.prev-MMDD-HHMM`. The login stays the one you gave Armbian. Armbian starts an SSH server, and this leaves
it on. To switch it off: `sudo systemctl disable --now ssh`.

Every file in `files/` runs on HOM3's own boards. `install.sh` is new: it was tried on a copy of a file system,
not on a board yet.

## What HOM3OS starts it from

HOM3OS looks for these on the card's first partition, HOM3BOOT:

| File | What it is |
|---|---|
| `/hom3li/Image`, `/hom3li/initrd.img` | Armbian's kernel and its initial ramdisk, from its `/boot` |
| `/hom3li/cmdline` | The kernel's command line. `root=UUID=` in it names HOM3 Linux's partition, an ext4 file system on the same card |
| `/hom3li/hom3li.dtb`, `/hom3li/hom3live.dtb` | The two trees `boot/trees.sh` makes, for the Orange Pi 5 Plus |
| `/ok3588c/hom3.dtb` | The tree for the Forlinx OK3588-C |
| `/hom3li/vmimage` | The kernel for the window. Without it the window starts Armbian's own, and its screen stays blank |
| `/hom3li/kde` | An empty file that says KDE Plasma is installed. HOM3OS then offers it |

Then HOM3OS's BOOT tab offers HOM3 Linux, and so do `linux` and `vm` at its prompt. From the window you come back
by dragging down from the top edge, with a finger or the mouse.

HOM3OS starts its own copy of the kernel. So before HOM3 Linux goes online, hold the packages that belong to it,
or an update takes away the modules that copy loads. `hom3-wifi` does it by itself. By hand:
`sudo hom3-wifi hold`.

## The kernel for the window

On Ubuntu 24.04:

    sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu
    bash kernel/build.sh CONFIG VERSION

`CONFIG` is `/boot/config-$(uname -r)` from the board, and `VERSION` is what `uname -r` says there.
[kernel/window.config](kernel/window.config) lists what is built in and why. The kernel's source is Armbian's,
unchanged, fetched at one commit.

## The tree for the Forlinx OK3588-C

    sudo apt install -y cpp device-tree-compiler python3
    bash boards/forlinx-ok3588-c/build.sh

It takes the chip's part from the kernel source that `kernel/build.sh` fetches, so run that first.
