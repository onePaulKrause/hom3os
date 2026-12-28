# linux: HOM3 Linux

HOM3 Linux is [Armbian](https://www.armbian.com), the kind built on Ubuntu, with Rockchip's 6.1 kernel, set up
to live beside HOM3OS on one card. It's there for what HOM3OS doesn't do itself: a network, a desktop, other people's
programs. Armbian isn't in this folder. What HOM3 adds to it is.

It runs in two ways:

- **In a window.** HOM3OS and the app go on, and Linux is a guest beside them. HOM3OS gives it memory, processor
  cores, its own part of the card, a screen, keyboard, mouse and touch, and any USB device you hand over.
- **On the whole machine.** HOM3OS starts it and ends. Switch the board off and on, and HOM3OS is back.

One command [puts both on one card](#beside-hom3os-on-one-card). Or
[turn an Armbian that you have into HOM3 Linux](#put-it-into-an-armbian), without HOM3OS.

## Beside HOM3OS, on one card

This takes a card image with HOM3OS on it, fetches Armbian's own image, and makes one card image with both. All of it
happens on your computer. HOM3 gives out no image with Linux on it.

| You need | |
|---|---|
| The board | An Orange Pi 5 Plus with an HDMI monitor, a mouse and a keyboard |
| A computer | Ubuntu 24.04, or WSL 2 with it on Windows, and 20 GB of free disk. With `ROOM=small`, 14 |
| HOM3OS | The card image that [os/README.md](../os/README.md#build-it) makes, alone or with the HOM3 app, or an official one from [hom3.org](https://hom3.org/os.html#images) |
| A card | A microSD card of 16 GB or more. Everything on it will be gone |
| Time | Half an hour to three hours, by the computer. Most of it compiles the window's kernel, and only the first time |

With HOM3OS built in `~/hom3os/os` as its page says:

    sudo apt update
    sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu device-tree-compiler curl xz-utils python3 openssl
    cd ~/hom3os/linux
    bash card/make.sh ../os/hom3os-card.img ../hom3os-linux.img.xz

The card with [the HOM3 app](../os/README.md#with-the-hom3-app) is `my-card.img` there. For that one, write
`../os/my-card.img` in the last line.

It asks for a name and a password, which are yours in HOM3 Linux, and for your password on this computer. Then it goes
on by itself. At the end it says `== done:` and what kind of card to take. Write the file to the card with balenaEtcher
or Raspberry Pi Imager. Both take it as it is.

The new image has your account in it, and Armbian's and Ubuntu's programs. It's for your own cards. Whoever wants one too
makes it the same way.

HOM3OS starts from the card as always. Its BOOT tab now has HOM3 Linux:

- **HOM3 Linux in a window** starts it beside HOM3OS. You see HOM3's mark until its login is there. Dragging down from
  the top edge brings you back.
- **Mobile (GNOME)**, clicked twice, gives it the whole machine.

You log in with the name and the password you gave. The first start takes longer than later ones.

**What's in it.** Armbian 26.8.2 for the Orange Pi 5 Plus: Ubuntu 26.04 with the GNOME desktop and the kernel
6.1.115-vendor-rk35xx, the one HOM3 Linux runs on HOM3's own boards. `card/make.sh` fetches it from Armbian's archive
and compares its SHA-256. It changes nothing in the image you give it, and nothing on your computer outside this
folder.

<!-- tested:start -->
**It's new.** Nobody has started a card made this way on a board yet. If you do,
[tell us how it went](https://github.com/onePaulKrause/hom3os/issues/new/choose).
<!-- tested:end -->

Four things you can change:

- `LINUX_GIB=26` in front of the last command gives HOM3 Linux more room, for a card of 32 GB.
- `ROOM=small` in front of it is for a disk with little room: what was fetched and compiled is deleted as soon as it has
  done its part.
- `WINDOW=no` leaves out the window's kernel and saves the longest step. HOM3 Linux then starts on the whole machine
  alone.
- The name of another Armbian image as a third argument takes that one: 26.11.3, with the kernel 6.1.172, is the other
  one the scripts know. Nobody has tried that one yet.

## What is in here

| Where | What it holds |
|---|---|
| `card/` | Puts HOM3 Linux beside HOM3OS on one card: `make.sh` is the command, the others are its parts |
| `files/` | The files HOM3 Linux has beside Armbian's, each at its place. One is the HOM3 mark, a trademark of HOM3 Technologies LLC |
| `install.sh` | Puts them into an Armbian and switches their services on |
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

This is HOM3 Linux by itself, on a card of its own. On an Orange Pi 5 Plus that runs Armbian's Ubuntu with the vendor
kernel:

    sudo apt install -y git
    git clone https://github.com/onePaulKrause/hom3os
    cd hom3os/linux
    sudo bash install.sh
    sudo reboot

It downloads nothing and deletes nothing. A file it replaces stays beside the new one as
`NAME.prev-MMDD-HHMM`. The login stays the one you gave Armbian. Armbian starts an SSH server, and this leaves
it on. To switch it off: `sudo systemctl disable --now ssh`.

Every file in `files/` runs on HOM3's own boards. `install.sh` was tried on a copy of a file system, not on a
running board yet.

## What HOM3OS starts it from

HOM3OS looks for these on the card's first partition, HOM3BOOT. `card/make.sh` puts them there:

| File | What it is |
|---|---|
| `/hom3li/Image`, `/hom3li/initrd.img` | Armbian's kernel and its initial ramdisk, from its `/boot` |
| `/hom3li/cmdline` | The kernel's command line. `root=UUID=` in it names HOM3 Linux's partition, an ext4 file system on the same card |
| `/hom3li/hom3li.dtb`, `/hom3li/hom3live.dtb` | The two trees `boot/trees.sh` makes, for the Orange Pi 5 Plus |
| `/ok3588c/hom3.dtb` | The tree for the Forlinx OK3588-C |
| `/hom3li/vmimage` | The kernel for the window. Without it the window starts Armbian's own, and its screen stays blank |
| `/hom3li/kde` | An empty file that says KDE Plasma is installed. HOM3OS then offers it |

The card's start menu, `extlinux/extlinux.conf`, gets two entries more. HOM3OS needs neither. They are for whoever puts one
of them behind `default` on a PC: `hom3li` is HOM3 Linux on the whole machine, by way of HOM3OS, and `hom3ld` is HOM3
Linux alone.

On a card you lay out yourself, give HOM3BOOT clusters of 4 KiB at most. With larger ones the window doesn't start, and
HOM3OS says `file larger than the space for it`.

HOM3OS starts its own copy of the kernel. So the packages that belong to it have to be held, or an update takes away
the modules that copy loads. `card/make.sh` holds them from the start, and so does `hom3-wifi`. By hand:
`sudo hom3-wifi hold`.

## The kernel for the window

`card/make.sh` builds it when it needs it. By itself, on Ubuntu 24.04:

    sudo apt install -y git make flex bison bc libssl-dev libelf-dev gcc-aarch64-linux-gnu
    bash kernel/build.sh CONFIG VERSION

`CONFIG` is `/boot/config-$(uname -r)` from the board, and `VERSION` is what `uname -r` says there.
[kernel/window.config](kernel/window.config) lists what is built in and why. The kernel's source is Armbian's,
unchanged, fetched at one commit.

## The tree for the Forlinx OK3588-C

    sudo apt install -y cpp device-tree-compiler python3
    bash boards/forlinx-ok3588-c/build.sh

It takes the chip's part from the kernel source that `kernel/build.sh` fetches, so run that first.
