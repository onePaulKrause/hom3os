# os: the operating system

A kernel written from scratch in Rust for 64-bit ARM, and everything it takes to put it on a card. It
runs programs built for Linux on ARM with the musl library, Python among them, with no Linux under
them.

## What is in here

| Where | What it holds |
|---|---|
| `src/` | The kernel: one crate, no dependencies. Each file's first lines say what it does and where its facts come from |
| `src/board.rs`, `src/boards/` | What is wired to the chip, one file per board. The rest of the kernel asks here |
| `boards/` | One folder per board: `board.toml` says what works on it, for [BOARDS.md](../BOARDS.md) |
| `boot/` | Builds U-Boot and the board's device tree. `pins.txt` names every source by its hash |
| `card/` | Makes the card image from the files the two builds leave |
| `vm/` | Makes the download for a virtual machine: HOM3OS in a window on a PC or a Mac, no board needed |
| `docs/OS-ABI.md` | What HOM3OS offers programs beside ordinary files: screen, touch, 2D block, sound. The engine carries the same page |
| `assets/` | The HOM3 mark as the kernel draws it. A trademark of HOM3 Technologies LLC |
| `tools/` | Two helpers: function names for crash reports, and the letters in the kernel |
| `KNOWN_ISSUES.md` | What doesn't work yet |
| `THIRD_PARTY_NOTICES.md` | The parts made by others |

One part isn't here yet: HOM3's own mesh link. `src/mesh.rs` keeps its place, and its protocol gets
published later.

## Build it

This makes a card for the Orange Pi 5 Plus that starts to HOM3OS's own screens and terminal. The HOM3
app on top of it needs Python, its libraries and the engine. That build follows here; until then, the
[official image](https://hom3.org/os.html#images) has them.

You need Ubuntu 24.04, 3 GB of disk space and an internet connection.

1. Install what the builds use:

       sudo apt update
       sudo apt install -y git make gcc bison flex bc swig python3-dev python3-setuptools python3-pyelftools libssl-dev libgnutls28-dev uuid-dev gcc-aarch64-linux-gnu rustup

2. Get the source and build the kernel. The first time, `rustup` fetches the compiler that
   `rust-toolchain.toml` names:

       git clone https://github.com/onePaulKrause/hom3os
       cd hom3os/os
       bash build.sh

   Its last line is `== built hom3os.bin (... bytes)`.
3. Build U-Boot and the board's device tree:

       bash boot/build.sh

   Its last line is `== done: boot/out/u-boot-rockchip.bin and boot/out/board.dtb`.
4. Make the card image:

       bash card/make.sh hom3os-card.img

   It says `every part read back` when the image is good.

`bash build.sh ok3588c` builds the kernel for the Forlinx OK3588-C. The build of a card for that board
isn't here yet.

## Without a board

HOM3OS also runs in a virtual machine: the `virt` machine for 64-bit ARM of QEMU, version 6.2 or newer. With step 1
and 2 from above done:

    bash build.sh vm
    bash vm/make.sh hom3os-vm.zip

Unpack the zip, on this computer or another one. Its `README.txt` says how to start it on Windows, on a Mac and on
Linux. `src/virt.rs` says what stands in for a board's parts. The one with the HOM3 app in it is among the
[official images](https://hom3.org/os.html#images).

There's no network, sound, USB, touch or HOM3 Linux in it, and its speed says nothing about a board's.

## Files you have to fetch yourself

None. `boot/build.sh` fetches U-Boot from its own repository, and two start-up files from Rockchip's
repository [rkbin](https://github.com/rockchip-linux/rkbin): the memory start-up and BL31. Every
RK3588 board needs those two, they're closed, and their terms are Rockchip's.
[boot/pins.txt](boot/pins.txt) has the commit of each source and the SHA-256 of each file. The build
stops when one differs.

## Put it on a card and start it

You need a microSD card of 4 GB or more, a monitor on HDMI, a USB mouse and a USB keyboard.

1. Write the image. With a card reader on `/dev/sdX` (look with `lsblk`: the wrong name overwrites the
   wrong disk):

       sudo dd if=hom3os-card.img of=/dev/sdX bs=4M conv=fsync status=progress

2. Take an eMMC module off the board, if there is one, and any card out of its slot. Put the new card
   in. Connect the monitor, the mouse and the keyboard. Nothing has to be on the serial pins. Switch the
   board on.
3. After about five seconds the HOM3 mark is on the monitor, and then "Welcome to HOM3" asks for a
   new PIN. After it you have HOM3OS's own screens. TERM is its terminal: type `help`. The HOM3 tab
   waits for the app, which this card doesn't have.

If it stops on the way, put the card in a PC. The first partition has the start menu,
`extlinux/extlinux.conf`. Put `onecore` behind `default` there, in place of `hom3os`: HOM3OS then starts
with one core and without USB, so there's no mouse and no keyboard. `serial` starts it for the serial
line alone. Keep the file's line ends as they are (Notepad does). Then tell us which of them came up:
contact@hom3.org.

## Serial console

3.3 V, 1,500,000 baud, 8 data bits, no parity, 1 stop bit, no flow control. The Forlinx OK3588-C has its
own USB port for this, marked Debug, and runs at 115,200 baud.

On the Orange Pi 5 Plus it's the header of three pins beside the USB-C power socket: GND, RX and TX, as
the board's labels say. Connect GND to GND, the board's TX to the adapter's RX, and the board's RX to the
adapter's TX. Leave the adapter's power wire off.

HOM3OS writes its whole start there, stage by stage, and then takes commands. U-Boot writes there before
it, and reads nothing: it starts HOM3OS at once. Whoever is on this line has full control of the machine.

| Type | To see or do |
|---|---|
| `help` | Every command |
| `mmu` | The memory the device tree names |
| `ps` | The threads, and which core each runs on |
| `sd` | The card: its size and its clock |
| `temp` | Temperatures and the fan |
| `random` | Where the random numbers come from, and whether they can be relied on |
| `fs ls /` | The files of the program image |
| `hdmi` | Run the monitor's stages again, after a cable change |
| `panel on` | Light a touch panel that wasn't noticed at the start |
| `date set 2026-12-25 18:30:00` | Set the clock, in UTC |
| `vault reset` | Forget the PIN |
| `reboot`, `shutdown` | Both save first |

## A touch panel

HOM3OS asks at every start whether a panel is plugged in, by its touch controller. With none, the
monitor is the screen. Which panel it can be is written in `panel.txt` on the card: its timings and the
commands that set it up. No panel's settings come with this tree or with the images:
[boards/orange-pi-5-plus/panel.txt](boards/orange-pi-5-plus/panel.txt) describes none, and says how to
write your panel's from its maker's data sheet. HOM3OS drives panels of 800 x 1280 pixels with a Goodix
GT9271 touch controller.

## Another board

1. Copy `src/boards/opi5plus.rs` to a file for your board, and put your board's lines and pins in it. A
   part your board doesn't have is `None`. The pins of the HDMI ports are in `src/hdmi.rs`, in `PORTS`.
2. Name it in three places: `src/board.rs` (the file, and its device tree's name in `KNOWN`),
   `Cargo.toml` (`[features]`) and the list at the top of `build.sh`.
3. In `boot/`, change the target and the device tree at the top of `build.sh`, and the model name it
   checks.
4. Build all three, with your kernel's name for the card: `bash card/make.sh my-card.img hom3os-yours.bin`.

[PORTING.md](../PORTING.md) takes it from there.

## Where it meets the engine, the app and HOM3 Linux

[docs/OS-ABI.md](docs/OS-ABI.md) is the whole interface for programs, and the engine carries the same
file. The engine is one library in the app's process (`/usr/lib/hom3os/libhom3nfe.so`). The app is
Python. It runs on HOM3OS as it runs elsewhere, from a read-only program image on the card; what it
writes goes into memory and from there to the card.

HOM3 Linux has a folder of its own, [linux/](../linux/). `src/hv.rs` runs it in a window beside HOM3OS,
and `src/linux.rs` hands it the whole machine. Its README lists the files both look for on the card.
