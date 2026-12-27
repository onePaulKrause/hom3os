# Boards

<!-- count:start -->
HOM3OS runs on two boards today. One more is being brought up. Another 53 use the RK3588 or the RK3588S, and nobody has tried them yet.
<!-- count:end -->

Have one of those, or a board of your own? [PORTING.md](PORTING.md) takes you through it step by
step. Your name goes in this table with the board.

## What works today

<!-- works:start -->
|  | Orange Pi 5 Plus | Forlinx OK3588-C |
|---|---|---|
| Status | Tested | Tested |
| Official image, from hom3.org | alpha 1 | No |
| Chip | RK3588 | RK3588 |
| Memory tested | 16 GB | 8 GB |
| Kept by | HOM3 | HOM3 |
| Starts from a microSD card | Yes | Yes |
| Serial console | Yes | Yes (1) |
| Touch panel | No report yet (2) | No |
| HDMI monitor | Yes | Yes |
| USB mouse | Yes | Yes |
| USB keyboard | Yes | Yes |
| Sound | Partly (3) | No |
| HOM3 app | Yes | Yes |
| HOM3 Linux in a window | Yes (4) | Yes |
| HOM3 Linux on the whole machine | Yes (5) | Yes |
| eMMC or NVMe storage | No | Partly (6) |
| Wired network under HOM3OS | No (7) | No |
| Wi-Fi and Bluetooth under HOM3OS | Planned | Planned |
| Mesh radio under HOM3OS | Planned | Planned |

1. Forlinx OK3588-C, serial console: 115,200 baud, on the board's own USB port marked Debug
2. Orange Pi 5 Plus, touch panel: MIPI panels of 800 x 1280 with a Goodix GT9271 touch controller. The image has no panel's settings: panel.txt on the card says how to write yours
3. Orange Pi 5 Plus, sound: HOM3OS plays its own start sound on the headphone jack and the speaker connector. The app has no sound yet
4. Orange Pi 5 Plus, HOM3 Linux in a window: HOM3 Linux isn't in alpha 1's image
5. Orange Pi 5 Plus, HOM3 Linux on the whole machine: HOM3 Linux isn't in alpha 1's image
6. Forlinx OK3588-C, eMMC or NVMe storage: The module's 64 GB eMMC: HOM3OS can be installed on it and starts from it. No NVMe
7. Orange Pi 5 Plus, wired network under HOM3OS: HOM3OS has no driver for the board's network ports yet

Being brought up now: **HOM3 mainboard** (RK3588, by HOM3).
<!-- works:end -->

## What the words mean

| Word | What it promises |
|---|---|
| Tested | HOM3 has this board and has run HOM3OS on it. The table says what worked. |
| Community | Someone outside HOM3 brought it up, a second person has started it, and its keeper tries each new release on it. HOM3 has reviewed the code but hasn't run it. |
| In progress | Someone is bringing it up now. |
| Not tried | An RK3588 or RK3588S board with no report yet. It may need little more than a board file, or it may need a driver. |

A Community board that misses two releases in a row goes back to In progress until someone tries it
again.

## Who made it, and who checked it

| What | Made by | What HOM3 did |
|---|---|---|
| An official image, from [hom3.org](https://hom3.org/os.html#images) | HOM3 | Built it, and started it on that board, or in its window on a PC |
| A Tested board | HOM3 | Ran it. The table above says what worked |
| A Community board | The person under "Kept by" | Reviewed the code. We publish no image for it, because we can't test one |
| A fork we link to | The fork's owner | Nothing. The link only helps you find it |

To try a Community port, build it yourself from the source here. An image from anyone but HOM3 can
carry malware, whatever it's called.

## Most useful next

1. **Orange Pi 5 Max or Orange Pi 5 Ultra.** The closest relatives of the board we test on. Mainline
   Linux keeps the common parts of all three in one shared file.
2. **Any other RK3588 board with HDMI and a microSD slot.** A monitor, a USB mouse and a USB keyboard
   are enough.
3. **An RK3588S board**, such as the Orange Pi 5 or the Radxa ROCK 5C. The same processor cores with
   fewer ports. The first one shows the way for all the others.
4. **No board at all.** HOM3OS runs in a window on a PC: [os/README.md](os/README.md#without-a-board). We've
   started it on Linux and on Windows, and not yet on a Mac. Have one? Get it going there and tell us how it
   went: contact@hom3.org.
5. **Another chip**, such as the RK3576 or the Raspberry Pi 5's BCM2712. A big job: every driver for
   the chip is new. Open an issue first and we'll tell you what carries over.

## Drivers we need

| Part | Today | What it opens up |
|---|---|---|
| Wired network | No driver: HOM3OS itself is offline | The app and its web window online |
| Wi-Fi and Bluetooth | Planned | The same, without a cable |
| Mesh radio (SX1262) | Planned | HOM3-to-HOM3 messages with no internet |
| Graphics chip (Mali-G610) | No driver: the processor draws, and the chip's 2D block helps it copy and scroll | Smoother pages, less heat |
| Sound for programs | HOM3OS plays its own start sound and gives programs no way to play theirs | Pages and games with sound |
| PCIe and NVMe | No driver | Storage many times faster than a card |
| USB 3 speed | The USB 3 ports run at USB 2 speed | Faster sticks and disks |
| Touch panels | No panel's settings come with HOM3OS. [panel.txt](os/boards/orange-pi-5-plus/panel.txt) says how to write them for a panel of 800 x 1280 pixels, from its maker's data sheet | Handhelds |

## Not tried yet

Pick one, open a [Port a board](https://github.com/onePaulKrause/hom3os/issues/new/choose) issue so
nobody does it twice, and go. Board names belong to their makers, who have no part in HOM3OS.

<!-- untested:start -->
### RK3588, 34 boards

| Maker | Boards |
|---|---|
| ArmSoM | AIM7 IO, Sige7, W3 |
| Banana Pi | M7 |
| Boardcon | EM3588 |
| Cool Pi | CM5 EVB, GenBook |
| Cyber Aib | RK3588 |
| EmbedFire | LubanCat 5IO |
| Firefly | ITX-3588J |
| FriendlyElec | CM3588 NAS, NanoPC-T6, NanoPC-T6 LTS |
| FxBlox | RK1 |
| HINLINK | H88K |
| IMB | IMB3588 |
| LinkEase | EasePi R2 |
| Mekotronics | R58 MiniPC, R58-4X4, R58HD, R58X, R58X-4G, R58X-Pro |
| Mixtile | Blade 3, Core3588E |
| Orange Pi | 5 Max, 5 Ultra |
| Radxa | ROCK 5 ITX, ROCK 5B, ROCK 5B+, ROCK 5T |
| Seeed Studio | reComputer RK3588 |
| Turing | RK1 |
| Youyeetoo | YY3588 |

### RK3588S, 19 boards

| Maker | Boards |
|---|---|
| ArmSoM | CM7s IO, Sige7s |
| EmbedFire | LubanCat 4 |
| Firefly | Station M3 |
| FriendlyElec | NanoPi M6, NanoPi R6C, NanoPi R6S |
| Hardkernel | ODROID-M2 |
| Indiedroid | Nova |
| Khadas | Edge2 |
| Mekotronics | R58S2 |
| Orange Pi | 5, 5B, 5 Pro |
| Radxa | CM5 and CM5 IO, ROCK 5A, ROCK 5C |
| StonedEdge | Retro Lite CM5 |
| Youyeetoo | R1 v3 |

The list comes from [Armbian's board support, December 2026](https://github.com/armbian/build/tree/main/config/boards). Something missing? Tell us.
<!-- untested:end -->
