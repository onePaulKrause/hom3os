# Known issues in alpha 1

Worst first. All of this is about the Orange Pi 5 Plus, the one board alpha 1 has an image for. The virtual
machine has a part of its own at the end.

- **There's no network.** HOM3OS has no network driver yet, so the app reaches nothing beyond this device. It
  starts and works, but the web window opens nothing, and neither does anything else that needs the internet or
  another computer.
- **HOM3 Linux isn't on the card.** The BOOT tab says so.
- **We've tried it on one board,** with 16 GB of memory. The board is also sold with less, and we don't know
  how HOM3OS runs on those.
- **The board may start from something else than your card.** It looks in its own flash chip and on an eMMC
  module first. If HOM3OS doesn't start, take the eMMC module off. A boot loader in the flash chip can get in
  the way too. A board that was set up to start from an NVMe drive has one, and we haven't tried HOM3OS on such
  a board.
- **The PIN locks the screen, not the card.** Your files on the card aren't encrypted. Whoever has the card
  can read them.
- **The serial console doesn't ask for the PIN.** Whoever connects a cable to it has full control. It's also
  the only way back in when you forget the PIN: type `vault reset`, then `reboot`, and HOM3OS asks for a new
  one. Your files stay.
- **There's room for 256 MB of your own files.** HOM3OS keeps them in memory and saves them to the card about
  five seconds after a change. If you pull the plug sooner, the last changes are lost. SYS > Shut down saves
  first.
- **The picture is 1920 x 1080 at most.** A monitor with another format of its own gets that format if HOM3OS
  knows it, else 1920 x 1080 at 60 Hz. A monitor that can't show that stays dark. With two monitors, only one
  is used.
- **HOM3OS's own screens are upright,** made for a handheld. On a monitor, the lock screen and HOM3OS's own
  tabs stand in the middle, with nothing beside them. The app fills the monitor.
- **A touch panel needs its settings from you.** The image has no panel's settings, so a panel stays dark and
  the monitor is the screen. `panel.txt` on the card's first partition says how to write your panel's, from its
  maker's data sheet. HOM3OS drives MIPI panels of 800 x 1280 on four lanes with a Goodix GT9271 touch
  controller. On a larger panel, text comes out larger than it should.
- **Sound comes out of the board's own headphone jack and speaker connector,** not out of the monitor. The app
  makes no sound yet.
- **USB runs at USB 2 speed,** the blue ports too. The USB-C port isn't used. HOM3OS reads sticks (FAT and
  exFAT). The one thing it writes to them is the backup under BOOT > HOM3OS and the stick.
- **The clock can start on a wrong date.** No network sets it. In the TERM tab, type
  `date set 2026-12-25 18:30:00` with your own date and time in UTC. The board keeps it as long as it has
  power, or a battery for its clock.
- **The app waits when there are no random numbers for its keys.** HOM3OS gets them from the board's chip. If
  the chip gives none, the app doesn't start, and the HOM3 tab says why. HOM3OS keeps asking. If it stays like
  that after the power was off and on, tell us: contact@hom3.org.
- **Nothing is drawn by the graphics chip.** The processor does all of it, so long pages can scroll unevenly.
- **Not there yet:** NVMe drives, eMMC, Wi-Fi, Bluetooth, mesh radio. HOM3OS writes to the microSD card alone.
  It leaves an NVMe drive or an eMMC module in the board as it is.

## The web window

It opens nothing in this image, because there's no network. Once there is:

- Don't sign in to anything important in it. Its encryption is our own, and nobody outside HOM3 has
  reviewed it. It also doesn't check whether a site's certificate has been revoked.
- It shows pages and forms, and runs no scripts of outside sites. Many sites need theirs.

## In a virtual machine

You can also try HOM3OS in a window on your computer, in QEMU. What's above about sockets, sticks, panels, sound
and the start doesn't count there. This does:

- **It's slower than a board on most computers.** QEMU plays the ARM chip as well, unless your computer has one
  that it can use. Judge HOM3OS's speed on a board.
- **It's new.** We've started it on Linux, with QEMU 6.2, 8.2 and 11.2. If it doesn't start on your computer, tell us:
  contact@hom3.org.
- **There's no network, no sound, no USB stick and no HOM3 Linux** in the virtual machine.
- **The window is 1280 x 720.** For another size, change `hom3os.screen=1280x720` in the start file, up to
  1920 x 1080.
- **Closing the window is like pulling the plug.** SYS > Shut down saves first.
- **Whoever has the disk file can read what's in it,** as with the card.
