# Bring HOM3OS to your hardware

You need the board, a microSD card, and a USB serial adapter: 3.3 V, and able to run at 1,500,000
baud. The board's schematic helps a lot. While you wait for the board, start HOM3OS
[in a window on your PC](os/README.md#without-a-board) and look around.

Work from the microSD card only. Then a bad build costs you a rewrite of the card, and nothing on
the board changes.

## How big is the job?

| Your hardware | What changes | What stays |
|---|---|---|
| Another RK3588 board | U-Boot for that board, its device tree, and the parts around the chip: which HDMI port, USB power, touch panel, sound | The kernel, the drivers for what's inside the chip, the engine, the app |
| An RK3588S board | The same, with fewer ports: one HDMI or eDP output where the RK3588 has two, and no PCIe 3.0 | The same |
| An RK3588 board you designed | The same, plus everything you wired your own way | The same |
| Another chip | Every driver for the chip: interrupts, clocks, pins, card, display, USB | Scheduler, memory, system calls, files, shell, engine, app |

## Before you start

1. Look for the board in [BOARDS.md](BOARDS.md) and in the
   [open port issues](https://github.com/onePaulKrause/hom3os/issues?q=is%3Aissue+is%3Aopen+in%3Atitle+Port).
   If someone is on it, join them.
2. Open a "Port a board" issue. It tells others the board is taken, and it's where your questions get
   answered.
3. Fork this repository and make a branch named after the board.

## The steps

Each step ends with something you can see. Don't go on until you see it.

1. **U-Boot.** Start the board from the card with U-Boot alone. Upstream U-Boot has a configuration
   for many RK3588 boards. The chip also needs Rockchip's own memory setup file, which isn't in this
   repository. [os/README.md](os/README.md) says where to get it. If the board starts from its own
   storage instead, its maker's manual says how to make it prefer the card.
   *Done when* U-Boot's prompt answers on the serial console.
2. **First line.** Give the kernel a file for your board and build it, with U-Boot and your board's device
   tree: "Another board" in [os/README.md](os/README.md) has the steps. `os/card/make.sh` makes the card from
   them. U-Boot goes to sector 64. The first partition gets `hom3os.bin`, `board.dtb`, `panel.txt` and the
   start menu, `extlinux/extlinux.conf`. U-Boot starts its `default` entry at once and looks for no key.
   `CONFIG_BOOTDELAY=2` in `os/boot/settings.txt` gives you two seconds to stop it, while you work on it.
   *Done when* the serial console shows HOM3OS's banner, your board's name and all the processor cores.
   A good start has these lines among others:

       HOM3OS — native boot, no Linux
       board: opi5plus (this image: hom3os.bin); the device tree names this board
       mmu: ON at boot, caches live; ...
       cores: 8 running threads (4 Cortex-A76, 4 Cortex-A55); ...
       HOM3OS live. type 'help' here.

   Then type `mmu`: it lists the memory your board's device tree names.
3. **Card.** HOM3OS finds its own place on the card.
   *Done when* `sd` names the card, its size and its clock, and the start says
   `=> PASS (card read; region empty)`.
4. **Picture.** HDMI first, because every monitor speaks it. The pins of both ports are in `PORTS` in
   `os/src/hdmi.rs`: hold them against your board's device tree, because some boards use others.
   *Done when* the HOM3 logo is on the monitor.
5. **Mouse and keyboard.** Many boards switch USB power with a pin of their own, so look for that pin
   first. HOM3OS switches on the supply your board's device tree names for each port, if one of the chip's own
   pins controls it.
   *Done when* the pointer moves and you can type in the terminal.
6. **The app.** `bash app/build.sh` makes it, the same for every board, and `card/make.sh` puts it on the card.
   [os/README.md](os/README.md#with-the-hom3-app) has both lines.
   *Done when* you can set a PIN and open the Dashboard.
7. **Touch panel,** if you have one. A panel needs its start-up commands, its timings, and the pins
   for reset and backlight. The first two go into `panel.txt` on the card, the pins into your board's file.
   Take them from the panel's data sheet or from its maker, never from a Linux driver, and say so in two
   remarks at the top of `panel.txt`: `# source:` and `# license:`.
   Today HOM3OS takes panels of 800 x 1280 pixels with a Goodix GT9271 touch controller.
   *Done when* the picture fills the panel and a tap lands where you touched.
8. **HOM3 Linux in a window.** [linux/README.md](linux/README.md) lists the files HOM3OS looks for.
   *Done when* it reaches its login and you can swipe back.
9. **An hour on.** Take the serial adapter off, because nobody else will have one. Start the board again,
   and leave it running with the Dashboard open.
   *Done when* it comes up without the adapter every time, and still answers after the hour.

A port that reaches step 5 is already worth sending.

## What to send

- `os/boards/<your-board>/board.toml`: copy another board's file and fill it in. Then run
  `python3 tools/boards.py`, and the tables in BOARDS.md and README.md update themselves.
- The board's device tree and pin facts, in the same folder.
- U-Boot's version and the name of the configuration you used.
- The serial log from power-on to the app.
- A photo or a short clip.
- What doesn't work yet.

Send source, never an image: official images come only from hom3.org. Open a pull request with those. When a second person has started it on
the same board, the board moves to Community with your name on it.

**Trying somebody else's port?** Until it's in this repository, nobody at HOM3 has reviewed it. Read
it, build it yourself, and use a card and a network with nothing on them that you'd miss. Don't run an
image they send you.

## Three rules

1. **No pasted code, and nothing under the GPL in `os/`.** Linux, U-Boot and vendor kits come with
   licenses that don't fit this one.
   Learn from them how the hardware behaves, then write your own. Register addresses, timings and pin
   numbers are facts: use them, and say where you found them.
2. **Device trees are the exception.** Many Rockchip device trees in mainline Linux start with
   `(GPL-2.0+ OR MIT)`. You can use those here under MIT. Keep their notice, and check the first line
   of every file they include too.
3. **If an AI wrote part of it, say so,** and say what you ran on the real board. Most of HOM3OS was
   written that way. What counts is what the hardware did.
