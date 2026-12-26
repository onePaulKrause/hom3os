# What the engine needs from HOM3OS

The engine is a library in the app's process. It reaches the system through ordinary files,
six devices of HOM3OS's own and two Linux input devices. This page lists every one, what
crosses it, and what the engine does when it is missing. The code is `client/src/hom3os.rs`
(the only file with calls into the system) and the start of `client/src/lib.rs`.

Numbers are little-endian. `u32` and `u64` are unsigned words of that many bits.

## Where things are

| Path | What it is | Without it |
|---|---|---|
| `/usr/lib/hom3os/libhom3nfe.so` | The engine | The app serves its pages and nothing is drawn |
| `/app/hom3os_screens.py` | The view module, beside the app | The same |
| `/usr/share/fonts/hom3` | TrueType faces: Space Grotesk and JetBrains Mono when there, else DejaVu Sans and Sans Mono; DejaVu Serif; Noto Color Emoji | Built-in ASCII letters |
| `/etc/hom3/caps.json` | What this board has (below) | The view module does not start the engine |
| `/dev/hom3/screen`, `/dev/hom3/vsync`, `/dev/input/event0` | Screen, frame clock, touch and keys | The engine does not start |
| `/dev/hom3/hdmi` | The monitor | No monitor is used |
| `/dev/hom3/rga` | The 2D block | Scrolling copies on the processor |
| `/dev/input/event1` | The pointer | No wheel, no right button |
| `/dev/hom3/usb` | Which USB devices are attached | The on-screen keyboard is always offered |
| `/dev/hom3/sound` | Sound out. HOM3OS doesn't have it yet | Sound is rendered and dropped |
| `/dev/urandom` | Random numbers | The web window refuses to connect |
| `/media` | USB sticks, mounted | No game packs from sticks |

`/etc/hom3/caps.json` is read once at start:

    "panel": {"mm": [107.64, 172.22]}    a panel is wired; its glass in millimetres
    "panel": null                         no panel (also false, {"wired": false}, or no entry)
    "board": "name"                       printed on the log's `engine: board:` line
    "net": {"proxy": "127.0.0.1:3128"}    the web window's way out (The network, below)
    "internet": false                     the web window says the internet is off and tries nothing

Files the engine reads in `/etc/hom3os/`, all optional:

| File | Holds |
|---|---|
| `screen` | One word: `auto`, `monitor` or `panel` (The monitor, below). The engine writes it on Ctrl+M and reads it every 2 s |
| `roots.pem` | Root certificates to trust instead of the built-in set |
| `web-language` | The languages the web window asks pages in, such as `de, en` |
| `web-log-names` | Present: the log names the web window's sites instead of a code |
| `wallpaper.jpg`, `wallpaper.png` | The picture behind the app |
| `page-store.json` | What pages keep in localStorage (`HOM3_PAGE_STORE` names another file) |
| `nfe-off` | Present: the engine is not started |
| `pages-off`, `styles-off`, `dash-native` | Switches back to simpler drawing, for finding a fault |

In the environment: `HOM3OS_PORT` (the app's loopback port, else 8000), `HOM3_GAMES_DIR` and
`HOM3_GAMES_MAX_MIB` (Game packs, below).

Files the engine writes. A card that has been used holds them, so an image to give away must not
be made from one:

| Path | Holds |
|---|---|
| `/etc/hom3os/screen` | The screen chosen with Ctrl+M |
| `/etc/hom3os/page-store.json` | What pages keep in localStorage |
| `/etc/hom3os/games/` | What games drawn on a page's canvas keep |
| The game packs' folder | Installed packs, and saves under `saves/<game>/` |
| The downloads folder the app names | Files saved in the web window |

## Starting

The view module loads the library with `ctypes` and calls one of two functions:

    int hom3nfe_start(uint16_t port)    the engine on its own thread; returns 0 at once, -1 if no thread
    int hom3nfe_games(void)             the GAMES screen with no app; returns when it is closed (0), or 1

The engine sets each thread's stack size itself (8 MiB for its main, layout and games threads).
Its main thread asks to run on processors 4 to 7 (the RK3588's fast cores). A crash inside the
engine is caught and the engine starts again, up to five times; the app goes on either way.

Only one program can have the screen: a second open of `/dev/hom3/screen` answers EBUSY.

## The screen

`/dev/hom3/screen`, opened for reading and writing.

    SCREEN_INFO       _IOR('H', 1, 32)   8 x u32: width, height, bytes a row of the device's own
                                         buffer, pixel format (XR24), refresh in mHz, vsync kind
                                         (0 none, 1 timer, 2 the display's interrupt), touch
                                         contacts, backlight level (0 reads as 255)
    SCREEN_PRESENT    _IOW('H', 2, 24)   { u64 addr; u32 stride; u32 nrects; u64 rects; }
    SCREEN_BACKLIGHT  _IOW('H', 3, 4)    u32, 0 (off) to 255

The engine reads the size, the refresh, the vsync kind and the level, and leaves the rest.

The frame is 32 bits a pixel, XRGB8888, in the engine's own memory. `addr` points at it,
`stride` is its bytes per row, and `rects` points at `nrects` rectangles of four `u32` each
(x, y, width, height): the rows that changed since the last present, at most 64, else the
whole frame. The engine draws at whatever size SCREEN_INFO gives.

`/dev/hom3/vsync`: each read of 16 bytes waits for the next frame and gives its count and its
time in nanoseconds on the monotonic clock (two `u64`).

The top band of the panel is HOM3OS's own (the drag down for its screens): touches there do
not reach the engine.

## The monitor

`/dev/hom3/hdmi` takes the same SCREEN_INFO and SCREEN_PRESENT, with no touch. Opening it
stops HOM3OS's mirror of the panel; closing it brings the mirror back. The engine presents the
whole frame each time and PRESENT paces itself to the monitor. After a replug or a change of
monitor the next PRESENT answers ESTALE and the device polls readable until SCREEN_INFO is read
again. With no monitor, INFO says 0 x 0 and PRESENT answers ENODEV.

Which one is the screen, the one a page is laid out for and the mouse belongs to:

| `/etc/hom3os/screen` | A panel in caps.json | No panel in caps.json |
|---|---|---|
| `auto`, or no file | The panel. A monitor shows a second view of the page | The monitor |
| `monitor` | The monitor while one is plugged in, else the panel | The monitor |
| `panel` | The panel | The monitor |

An image for people who may have no panel should carry `monitor`, or name no panel in caps.json
when none answers at start.

## Touch, keys and the pointer

`/dev/input/event0` gives Linux input events (24 bytes each), read without blocking, with its
clock set to monotonic (EVIOCSCLOCKID):

- touches as multitouch protocol B (ABS_MT_SLOT, ABS_MT_TRACKING_ID, ABS_MT_POSITION_X and Y),
  up to ten contacts, in the panel's pixels;
- keyboard keys as EV_KEY with Linux key codes; the engine maps them itself (US layout);
- SYN_DROPPED, after which the engine forgets every contact.

`/dev/input/event1` is the pointer, opened when it appears and looked for again every 2 s:
ABS_X and ABS_Y (where HOM3OS has the mouse, in the panel's range), REL_WHEEL, BTN_RIGHT and
BTN_MIDDLE. A left click arrives as a touch on event0 at the mouse's place. REL_X and REL_Y
are used when sent: games turn by them, and they go on at the screen's edge.

`/dev/hom3/usb` is text; a line with `keyboard` in it means a keyboard is attached.

### Keys

Three key codes on event0 are HOM3OS's own, each sent as a press and a release:

| Code | Meaning | The engine |
|---|---|---|
| 0x1a1 | Show games | Opens its GAMES screen over the app |
| 0x1a2 | HOM3OS's own screen went over the program's | Pauses a running game |
| 0x1a3 | The program's screen is shown again | Sends its whole frame |

HOM3OS doesn't send these three yet.

From a USB keyboard the engine takes Ctrl+C and Ctrl+V (copy, paste), Ctrl+M (monitor or panel)
and Ctrl+G (games) for itself.

## The 2D block

`/dev/hom3/rga` runs batches of 80-byte records and returns when they are done.

    RGA_INFO   _IOR('R', 1, 32)   8 x u32: version, operations (bit 1 << code), formats (bit 1 << code),
                                  largest width, largest height, most records a batch, flags, -
    RGA_RUN    _IOW('R', 2, 16)   { u64 ops; u32 count; u32 flags; }   0 when all are done

    struct {                       one record
        u32 op;  u32 flags;        1 FILL, 2 COPY, 3 BLEND, 4 SCALE, 5 MASK
        u64 dst; u32 dst_stride; u32 dst_fmt; i32 dx, dy, dw, dh;
        u64 src; u32 src_stride; u32 src_fmt; i32 sx, sy, sw, sh;
        u32 color; u32 reserved;
    };

The engine uses one operation today: COPY (2) of XRGB8888 (format 1) between two buffers, for
scrolling. It uses it only after proving it at start: a test pattern copied by the block and
by the processor, compared pixel for pixel (the X byte left out unless flags bit 1 says it is
kept). Any refusal or difference, and the processor does the copying. The log's `engine: rga:`
line says which.

## Sound

`/dev/hom3/sound`, opened for writing by the engine's mixer and by nothing else. HOM3OS has no such
device yet: this is what the engine asks of it.

    SOUND_INFO   _IOR('S', 1, 32)   8 x u32: version, outputs present (bit 0 HDMI, bit 1 jack,
                                    bit 2 speaker), rates (bit 0 48000), channels, frames a
                                    period, periods in the ring, flags, -
    SOUND_SET    _IOW('S', 2, 16)   { u32 output; u32 rate; u32 volume; u32 flags; }
    SOUND_STATE  _IOR('S', 4, 16)   { u64 frames played; u32 underruns; u32 flags; }
    write()                         signed 16-bit stereo frames, interleaved

A write waits while the ring is full, and that wait is the mixer's clock. The engine needs
48000 Hz and two channels and converts everything else itself. `output` is the number of one
bit of "outputs present"; the engine sends volume 65535 and no mute, always, and leaves the
device's own volume to HOM3OS. It plays through the monitor while the monitor is the screen,
else the speaker, else the jack, else HDMI, and asks again when the screen moves or a write
fails. While nothing sounds it writes nothing. If SOUND_STATE is refused it reckons what the
ring holds by the clock.

The engine has no microphone code.

## The network

Only the web window goes beyond the device, and only `client/src/web.rs` opens those
connections. It needs:

- **Names and sockets.** Ordinary TCP connections with timeouts and name lookup through the C
  library, or an HTTP CONNECT proxy named in caps.json (`"net": {"proxy": "host:port"}`). With a
  proxy every connection goes through it as `CONNECT host:443` with TLS inside, end to end. A
  page's parts come six at a time, so six connections to one site at once.
- **Local addresses refused.** Without a proxy the engine checks every address a name resolves
  to and refuses this device's own and local ones. With a proxy it never learns the address, so
  the proxy must refuse them: 0/8, 10/8, 100.64/10, 127/8, 169.254/16, 172.16/12, 192.0.0/24,
  192.168/16, 224/4, 240/4; ::, ::1, fc00::/7, fe80::/10, fec0::/10, ff00::/8, 64:ff9b:1::/48;
  and any of the IPv4 ones carried in ::ffff:0:0/96, ::/96, 64:ff9b::/96 or 2002::/16.
- **Random numbers.** Each connection's keys come from `/dev/urandom`, mixed with a second
  source (timing jitter). Without `/dev/urandom` the window refuses to connect.
- **The time.** Certificates are checked against the device's clock, and never against a date
  earlier than the day the engine was cut. A device whose clock is behind is told so on the
  page.

## Game packs

- `HOM3_GAMES_DIR` names the folder packs are kept in, and `HOM3_GAMES_MAX_MIB` the largest
  pack kept there. Without them: `games` in the app's data folder, 16 MiB a pack. The folder
  must do what a file system does (create, write, sync, rename over a file, remove, list) and
  report its free space; saves are small files under `saves/<game>/`.
- With no app running, HOM3OS can show the GAMES screen by running this in the app's environment. It has
  no place to start it from yet:

      cd /app; /usr/bin/python3 /app/hom3os_screens.py games

  It has the screen until it is closed, then exits: 0 closed, 1 could not run (one line on the
  console says why).
- A game's thread sleeps between frames for 1 to 16 ms. A wake within half a millisecond of
  the time asked keeps 60 frames a second even.

## What the engine would use, and does not have

Open points between the engine and HOM3OS. None of them stops anything today.

- The pointer in the monitor's own range while the monitor is the screen. Today the engine
  takes each axis of the panel's range to the monitor in proportion.
- The monitor's size in millimetres, from its EDID. Today a monitor's scale comes from its
  lines alone.
- A smaller surface that the display controller scales up, so a 4K monitor costs what a 1080p
  one does.
- The web window in a process of its own, before it may run a site's scripts.
- Revocation data fetched in bulk and read on the device, so no one is asked about a site as
  it is opened.
- Gamepads, and a microphone.
