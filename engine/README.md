# engine: the page engine

It turns the HOM3 app's pages into what you see and touch on HOM3OS. It's written from scratch in
Rust: HTML, CSS, layout, text, drawing, sound and networking. There is no Chromium, WebKit or Gecko in
it, no graphics driver under it, and no Rust crate beside the standard library.

What isn't HOM3's:

- **QuickJS**, by Fabrice Bellard and Charlie Gordon, runs the pages' own scripts. Its source is in
  [third_party/quickjs/](third_party/quickjs/), unchanged.
- **Mozilla's root certificates** are what the web window checks sites against.
- **DejaVu** is where the built-in letters were drawn from, for a device that has no fonts. The checks
  draw with DejaVu and Noto Color Emoji.
- **Some routines follow published code** so closely that they owe it credit. Sound follows Chromium's,
  shadows, text contrast and the edges of shapes follow Skia's, and a few small ones follow others. None of
  those projects' files are here.

[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) names every one, with its version and its license.

## What it does today

The engine is a library inside the HOM3 app's process. It asks the app for its pages as a browser would,
lays them out, runs their scripts and paints the frame in memory. HOM3OS puts the frame on the screen
and hands back touches, keys and the mouse.

    the HOM3 app (Python, on this device only)
        |  its pages: HTML, CSS, scripts
    libhom3nfe.so (this folder)
        |  frames, touches, keys, sound
    HOM3OS: /dev/hom3/screen, hdmi, vsync, rga, usb, sound; /dev/input/event0, event1

| What | Result | Where and when |
|---|---|---|
| The app's pages drawn with their scripts running, with empty data | 49 of 49 | PC, December 24, 2026 |
| The app's pages opened with their scripts on a board | 18 | Orange Pi 5 Plus, November 6 to 18, 2026 |
| A game's 3D scene, painted by the processor at 480 x 270 and enlarged | 25 ms a frame | Orange Pi 5 Plus, November 18, 2026 |
| Public https sites opened, their certificates checked | 11 of 11 | PC, November 23, 2026 |
| This folder's own checks | all pass | PC with Ubuntu 24.04, December 24, 2026 |

**An ordinary web page** opens in the engine's web window, when the app's Portal asks for one. You get its
text, pictures, styles, links and forms. The site's own scripts don't run, so a site that builds itself
with scripts comes up empty or in parts. We tried the web window on a PC. The app
doesn't ask for one yet, so on a board nothing opens it today.

## Try it on a PC

You don't need a board, or the app. On Ubuntu 24.04, also under WSL on Windows:

    sudo apt update
    sudo apt install git gcc libc6-dev python3 openssl rustup
    rustup default 1.97.0
    git clone https://github.com/onePaulKrause/hom3os
    cd hom3os/engine
    sh tools/build.sh

The last command builds the engine and runs every check. It fetches nothing, takes ten to fifteen minutes
on two processor cores, and ends with `== ALL PC CHECKS PASS`. If something fails, it stops there and says
what. The checks leave pictures behind. `/tmp/engine-flow/03_dashboard.png` is a stand-in for the app, as
the 8-inch panel shows it.

Now draw a page of your own:

    mkdir -p /tmp/mypage
    echo '<html><body><h1>Hello</h1><p>Drawn without a browser.</p></body></html>' > /tmp/mypage/index.html
    python3 -m http.server 8200 --bind 127.0.0.1 --directory /tmp/mypage & sleep 1
    export HOM3_FONTS=$PWD/fonts HOM3_WEB_HOSTS=my.page=127.0.0.1:8200
    client/target/release/hom3nfe webshot http://my.page/ /tmp/mypage.png
    kill $!

Open `/tmp/mypage.png`. That's your page in the web window, at the size of the 8-inch panel. To see it laid
out for a monitor, run the lines again with `HOM3_MONITOR=1920x1080` in front of the `webshot` line.

## Build it for a board

    sh tools/build.sh
    sh tools/build-device.sh

The first compiles QuickJS for the board as well, once the cross tools are there. The second makes the
library. [docs/BUILDING.md](docs/BUILDING.md) names the tools and how to get them. One of them, the musl
toolchain, is made by `bash ../os/app/musl.sh`. So far this build has run on HOM3's own PC only.
[HOM3OS's build with the app](../os/README.md#with-the-hom3-app) does all of it by itself.

`os/` takes these from `~/hom3engine-out`, where the second command puts them with a `SHA256SUMS`:

| File | Goes to |
|---|---|
| `libhom3nfe.so` | `/usr/lib/hom3os/` on the card |
| `hom3os_screens.py`, a copy of `server/hom3os_screens.py` | `/app/` on the card |
| `NOTICE`, `NOTICE-rust-library.html` | Beside the image: the notices for this build |

What the engine needs from the system under it is in [docs/OS-ABI.md](docs/OS-ABI.md). To bring it to
another system, start there: it's six devices, a few files and ordinary Linux input events.

## What is in here

| Folder | What it holds |
|---|---|
| `client/src/` | The engine, in Rust. [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) says what each file does |
| `client/js/` | The document that a page's scripts see, and the C door to QuickJS |
| `client/assets/` | The root certificates and the built-in letters |
| `server/` | `hom3os_screens.py`, which the app loads on a board and which starts the engine, with its tests and their sample pages |
| `model/` | The drawing a second time, in Python. The checks hold the two to the same pixels |
| `tools/` | The builds, the checks, and a stand-in for the app |
| `fixtures/` | What the checks compare with: numbers, pictures and sounds. Most were measured in Chromium, on pages we wrote for it |
| `fonts/` | The fonts the checks draw with |
| `third_party/quickjs/` | QuickJS's source |
| `docs/` | How the engine is put together, how to build it, how each part behaves, and what it needs from the system |

## The checks

    sh tools/build.sh

It prints a line for each group of checks, about thirty in all. These say the most about the engine:

| A good run prints | What the engine is held to |
|---|---|
| `AUDIT PASS (82 checks)` | Rules for the code itself: no crates, `unsafe` in two files only, which files may open a connection, no root certificate but Mozilla's |
| `PIXELS MATCH (46 cases)` | The model in Python, pixel for pixel |
| `TEXT WIDTHS MATCH`, `SIZES MATCH` | Chromium's own measurements of 1,750 texts and 509 boxes |
| `GL PASS (35 scenes ...)` | Shaders that check themselves, and pictures Chromium drew of the same scenes |
| `CRYPTO PASS (144 checks ...)` | Test vectors from NIST and the RFCs, and signatures made by OpenSSL |
| `TLS PASS (27 connections ...)` | OpenSSL as the server: good sites, an expired one, wrong names, an issuer nobody trusts |
| `WEB GUARDS PASS (25 checks ...)` | Pages written to hang or crash a browser |
| `AUDIO MATCH (140 sounds ...)` | Chromium's sound, sample by sample |
| `GAMES WASM MATCH (73217 answers ...)` | V8's answers to the same WebAssembly |

Two checks need the HOM3 app's source. Without it they say `skipped`, and the run goes on.
[docs/BUILDING.md](docs/BUILDING.md) says how to give it to them.

## Limits

- **Its TLS and cryptography are our own, and nobody outside HOM3 has reviewed them.** They pass the
  published test vectors and connect to OpenSSL in every run. That finds wrong answers. It isn't a review.
- **It doesn't check whether a site's certificate has been revoked.** That's why the two roots behind
  October's compromised eMudhra certificates aren't in its list.
- **Outside sites get no scripts.** There is no HTTP/2, no web fonts, no WebP or GIF, and a page is cut
  after 16,000 pixels.
- **Text runs left to right.** Arabic, Hebrew and Hindi aren't laid out properly. Only characters in the
  installed fonts are drawn.
- **The processor draws everything.** A 3D scene that's too slow is painted smaller and enlarged, and a 4K
  monitor is slower than a 1080p one.
- **The app's scripts run inside the app's process.** A fault there can take the app down with it.
- **The app's MUSIC page opens, but nothing plays.** Its player doesn't start yet, and the engine reads only
  WAV files of up to 8 MB: no MP3, no radio.
- **Sound and the games screen haven't been reported running on a board.** They pass their checks on a PC.
- There is no microphone and no gamepad.

[docs/REFERENCE.md](docs/REFERENCE.md) goes through each part: how it behaves, and what's missing.

The root certificates are Mozilla's bundle 2.94, taken on December 24, 2026 from the files of Ubuntu's
`ca-certificates` 20261130ubuntu0.24.04.1. `client/assets/roots.pem` names each one with its SHA-256.
