# Known issues in HOM3 Linux

- **It isn't on alpha 1's own image.** You put it beside HOM3OS with `card/make.sh`. [README.md](README.md) says
  whether a board has started such a card yet.
- **A card for the Orange Pi 5 Plus only.** The build knows no other board yet.
- **HOM3OS stays offline.** HOM3 Linux has a network of its own, but HOM3OS and the app don't go online through
  it yet.
- **In the window, a network needs a USB device:** a network adapter, a Wi-Fi dongle, or a phone that shares its
  connection, handed over in HOM3OS's BOOT tab. The board's own network ports work on the whole machine only.
- **In the window there's no sound,** and no camera. Devices that send a steady stream aren't carried over.
- **In the window Linux's log complains** about every driver it loads: `failed to validate module`, with `BTF` in the
  line. It means nothing there. The driver works.
- **In the window the processor draws everything.** A desktop there is slower than on the whole machine.
- **On the whole machine it draws with the processor too,** as Armbian 26.8.2 comes. Armbian has switched its driver
  for the graphics chip on since 26.11.
- **The wall around the window isn't proven.** Linux sees only what HOM3OS gives it. Nobody outside HOM3 has
  tried to get through.
- **The whole machine has no wall.** HOM3OS isn't running then, and Linux can read and write the whole card.
- **The kernel stays at the version of the card.** Updates of everything else come from Ubuntu and Armbian as usual.
  A newer kernel means a new card.
- **A touch panel works only after HOM3OS has set it up.** Started without HOM3OS, HOM3 Linux uses the monitor
  alone.
- **On the Forlinx OK3588-C** the USB 3.0 and USB-C ports, the audio codec and the camera and LCD connectors are
  off.
- **`install.sh` hasn't run on a running board yet.** The files it places have.
