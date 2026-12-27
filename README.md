<p align="center">
  <img src="media/hom3os.png" width="820" alt="HOM3OS: our own Rust kernel. Linux is the guest. Alpha 1, for RK3588 boards. Official images only at hom3.org">
</p>

# HOM3OS

HOM3's own operating system for small ARM computers. The kernel is ours, written in Rust, with no
Linux underneath. The official image is made to start straight into the HOM3 app. HOM3 Linux, built on
Armbian, runs beside HOM3OS in a window, or takes the whole machine when you choose it.
[One command](linux/README.md#beside-hom3os-on-one-card) puts it on the same card.

No board? HOM3OS runs in a window on a PC too.

## Start here

| You have | Do this |
|---|---|
| **A web browser** | [Click through the HOM3 app](https://hom3.org/demo/), which the official image starts into. Nothing to install, no sign-up |
| **An Orange Pi 5 Plus** | [Get the official image](https://hom3.org/os.html#images), from $1. Write it to a card and start it, with an HDMI monitor, a mouse and a keyboard |
| **A PC or a Mac** | [Get HOM3OS in a window](https://hom3.org/os.html#images). It runs in QEMU, a free program, and changes nothing on your computer |
| **A PC with Ubuntu, or WSL** | [Compile HOM3OS and run it in a window](os/README.md#without-a-board), in QEMU. The whole system comes out as a zip of less than 1 MB. Or [make a card](os/README.md#build-it) for an Orange Pi 5 Plus. Both have HOM3OS's own screens and terminal, and [one command more](os/README.md#with-the-hom3-app) adds the HOM3 app.<!-- app:start --> That command is new: [tell us how it goes](https://github.com/onePaulKrause/hom3os/issues/new/choose).<!-- app:end --> Or [build our page engine](engine/README.md#try-it-on-a-pc) and draw a page with it |
| **An Orange Pi 5 Plus and a PC with Ubuntu** | [Put HOM3 Linux beside HOM3OS](linux/README.md#beside-hom3os-on-one-card), on one card |
| **A Windows, Mac or Linux PC** | [Run the HOM3 app](https://github.com/onePaulKrause/hom3-desktop) itself, free for personal use |
| **Another RK3588 board** | [Look it up](BOARDS.md), then [bring HOM3OS to it](PORTING.md) under your name |

**This is alpha 1.** Still missing: any network, signed start-up files, and a review by anyone outside
HOM3. The rest is in [os/KNOWN_ISSUES.md](os/KNOWN_ISSUES.md).

AI agents wrote this code under Paul Krause's direction. He tests it on real hardware.

## What is here

Code, for you to read, build and change. There is no image in this repository.

| Folder | What it is | Start here |
|---|---|---|
| **[os/](os/)** | The operating system: kernel, drivers, shell, board files, and the builds for a card and for a window on a PC | [os/README.md](os/README.md) |
| **[linux/](linux/)** | HOM3 Linux: the build that puts it beside HOM3OS on one card, what we add to Armbian, and the kernel for HOM3OS's window | [linux/README.md](linux/README.md) |
| **[engine/](engine/)** | Our own page engine, written in Rust. It draws the HOM3 app on HOM3OS, and it runs on a PC too | [engine/README.md](engine/README.md) |

The HOM3 app has a repository of its own: [hom3-desktop](https://github.com/onePaulKrause/hom3-desktop).

## Official images

**They come only from [hom3.org](https://hom3.org/os.html#images).** HOM3 builds each one and starts it
on the board it's for. Compare its SHA-256 with [hom3.org/sha](https://hom3.org/sha/) before you write it
to a card. If they differ, don't use it.

**An image from anywhere else isn't ours, GitHub included.** That goes for forks, copies of this page,
and anything linked in an issue or a comment. HOM3 hasn't checked it, and it can carry malware. Answers
from HOM3 come from @onePaulKrause, and GitHub marks them Owner. If anyone else offers you a file or a
command to paste, leave it alone.

## Boards

<!-- boards:start -->
| Board | Chip | Status | Image | Kept by |
|---|---|---|---|---|
| Orange Pi 5 Plus | RK3588 | Tested | alpha 1 | HOM3 |
| Forlinx OK3588-C | RK3588 | Tested | No | HOM3 |
| HOM3 mainboard | RK3588 | In progress | No | HOM3 |
<!-- boards:end -->

[BOARDS.md](BOARDS.md) shows what works on each one, and lists the RK3588 and RK3588S boards that
nobody has tried yet.

## Bring your own board

1. Pick a board in [BOARDS.md](BOARDS.md), or use one you designed.
2. Open a [Port a board](https://github.com/onePaulKrause/hom3os/issues/new/choose) issue, so nobody
   does the same one twice.
3. Follow [PORTING.md](PORTING.md), from the first line on the serial console to the app on the
   screen.

Send the port here and it's listed under your name. Or keep it in your own fork, and we'll link to
its source. [CONTRIBUTING.md](CONTRIBUTING.md) has the rules, and they're short.

To hear about each new version, press **Watch** at the top of this page, then **Custom**, then
**Releases**.

## License

**Source available, for individuals.** The terms are in [LICENSE.txt](LICENSE.txt). You may use HOM3OS,
change it, port it and share your fork, for personal, noncommercial use. Reviews are welcome: test it,
film it and publish what you find, paid or not.

A company may test it too, if it publishes the review. For anything else, companies, schools and
governments need a license from HOM3. So does anyone who sells hardware with HOM3OS on it. Write to
contact@hom3.org.

Parts made by others keep their own licenses. The lists: [os](os/THIRD_PARTY_NOTICES.md),
[linux](linux/THIRD_PARTY_NOTICES.md), [engine](engine/THIRD_PARTY_NOTICES.md).

## Good to know

- **The name.** HOM3, HOM3OS and the logo are trademarks of HOM3 Technologies LLC. A fork takes its
  own name. "Based on HOM3OS" is fine.
- **Security.** [SECURITY.md](SECURITY.md) says how to report a problem privately, and what this
  alpha does not protect against.
- **As is.** HOM3OS comes without any warranty. [LICENSE.txt](LICENSE.txt) says so in full.
- **Cryptography.** HOM3OS and the engine contain it. Some countries restrict its import, export or
  use, so check the rules where you are.

Patent pending. Part of the [HOM3 line](https://github.com/onePaulKrause/Hom3) |
[hom3.org](https://hom3.org)
