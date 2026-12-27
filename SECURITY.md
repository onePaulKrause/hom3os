# Security

## Fixed on December 26, 2026: random numbers

In every version of this source before the one that brought this note, commit 6e4f930 among them, the
random numbers that HOM3OS gave to programs could be worked out by anyone who knows roughly when the
program started. A key made with them is no secret.

They now come from the chip's own generator and from other sources
([os/src/random.rs](os/src/random.rs)). Type `random` in HOM3OS's terminal, and it says which. `=> PASS`
means that you can rely on them. That's what our Orange Pi 5 Plus says. On a machine where it says `WARN`,
programs get an error in place of random numbers, and the app doesn't start, so no key is made from weak ones.

If you built HOM3OS from one of those versions:

- Build it again and write it to a fresh card. An update in place keeps the old files.
- If you used the HOM3 app on it, set the app up from the start. A new PIN keeps the old keys.
- Don't go on using any key that was made there, and change every password you had saved in the app.

## Reporting a problem

Please report it privately on GitHub: open this repository's Security tab (newer pages call it
"Security and quality") and choose "Report a vulnerability". Please don't open a public issue for
it.

## Fakes

HOM3 publishes images only at [hom3.org](https://hom3.org/os.html#images). An image from anywhere else,
GitHub included, isn't ours. GitHub sees many copies of real projects with a swapped download, and
comments that offer a "fix": a file to open, or a command to paste. HOM3 answers only as @onePaulKrause,
and GitHub marks those answers Owner. If you find a fake that uses our name, don't open or run it. Tell
us at contact@hom3.org, and report it to GitHub.

## What this alpha does not protect against

- **The start-up files are not signed yet.** HOM3OS does not check the card before it starts from it.
  Compare the image's SHA-256 with [hom3.org/sha](https://hom3.org/sha) before you write it.
- **Rockchip's code runs first.** Every RK3588 board needs Rockchip's closed memory setup file, and it
  runs before HOM3OS does. So does BL31, also Rockchip's: it stays in the chip's highest privilege level and
  switches the processor cores on and off. We want to replace it.
- **Programs aren't walled off from HOM3OS yet.** The app runs with the kernel's own rights, in the same
  memory. A hole in one is a hole in both.
- **The PIN locks the screen, not the card.** Your files on the card aren't encrypted.
- **The serial console has full control.** Anyone who can connect a cable to the board can use it.
- **The window around HOM3 Linux is not proven.** HOM3OS keeps Linux and what runs in it apart from
  the rest, and we make no promise yet that the wall holds against an attack.
- **HOM3 Linux on the whole machine is on its own.** HOM3OS isn't running then, so it can't keep
  anything apart.
- **HOM3 Linux can be reached over a network.** It isn't on the alpha 1 image. If you put it on a card yourself, its
  login is the one you choose, and Armbian's SSH server is on: `sudo systemctl disable --now ssh` switches it off.
- **The web window is for reading, not for signing in.** In alpha 1 it opens nothing, because HOM3OS has no
  network yet. Its encryption is our own, and nobody outside HOM3 has reviewed it. It also doesn't check
  whether a site's certificate has been revoked.
  Every run of the engine's checks holds the cryptography to published test vectors (NIST's for SHA-2 and
  AES-GCM, and those of RFC 4231, 5869, 5903, 7748 and 8439) and to 27 connections with OpenSSL. That finds
  wrong answers. It isn't a review.

Found a way through? That's what this page is for. Tell us privately, and we'll say what we did about
it.
