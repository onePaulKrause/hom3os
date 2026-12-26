# Building and checking

Two scripts, run from this folder, the one that holds `client/` and `tools/`. Neither installs or
fetches anything. Inside the folder they write only `client/target/`, `client/Cargo.lock` and
Python's `__pycache__` folders, all of them in `.gitignore`.

## The PC build and every check

    sh tools/build.sh

Needs, on Linux x86-64 (or WSL on Windows):

| What | Checked with | On Ubuntu 24.04 |
|---|---|---|
| Rust, cargo and rustc | 1.97.0 | `sudo apt install rustup`, then `rustup default 1.97.0` |
| gcc and ar, for QuickJS and as Rust's linker | 13.3 | `sudo apt install gcc libc6-dev` |
| Python 3, its standard library only | 3.12 and 3.13 | there already, or `sudo apt install python3` |
| openssl, for the test certificates | 3.0 and 3.5 | there already, or `sudo apt install openssl` |
| node, optional: the page runtime's own test (`DOMTEST`) | 22 | `sudo apt install nodejs` (an older one, untried). Without node the line says so and nothing stops |

A newer Rust should do as well: there is no crate to fall out of step with it. An older one is
untried.

It takes ten to fifteen minutes on two cores. It stops at the first failure with `== STOP:` and the
lines that say what failed; when everything passes its last line is `== ALL PC CHECKS PASS`.
REFERENCE.md, "What the checks print", lists the lines before it.

Its five stages:

1. **Audits** (`tools/audit.py`): the rules in ARCHITECTURE.md.
2. **The view module's self-test**, the page runtime's test, and the reference layout of the
   test pages.
3. **The build**: the engine, QuickJS from its pinned source (`tools/quickjs.sh`), then the engine
   with QuickJS, which every later check runs on.
4. **Drawing**: pixels, scrolling, text widths, HTML trees, styles, layout and box sizes against
   the Python model and against Chromium's measurements; the 3D arithmetic and recorded scenes.
5. **The engine as a whole**, against a stand-in app on loopback: the door, sessions, forms and
   refusals; every monitor size; the web window's cryptography, TLS against OpenSSL (Python's
   `ssl`, servers on this PC only) and its pages against test sites on this PC; what a hostile
   page cannot do; sound; game packs; pages running their own scripts.

Nothing in it goes on the internet.

### What it writes, and where

| Where | What |
|---|---|
| `client/target/` | The build. `client/target/release/hom3nfe` is the PC program |
| `~/hom3engine-js/` | QuickJS compiled, for the PC and (with a cross compiler) for the device |
| `~/engine-*.log` | One log for each check; a `== STOP:` line names the one to read |
| `/tmp/engine-*` | Pictures and scratch files of the run |

### With the app's source

Two checks draw the HOM3 app's real pages and are skipped without them. Give the app's source
tree (the folder that holds `app/templates`) and they run; the tree is only read:

    HOM3_DEVTREE=/path/to/the/app sh tools/build.sh

They need Jinja: this PC's own, or the app tree's vendored wheel, read in place.

### Real sites

    sh tools/webreal.sh [more addresses...]

Optional, and the only script here that goes on the internet: it opens a dozen real sites in
the web window and writes a picture of each to `/tmp/engine-real`.

## The device build

    sh tools/build.sh           first: it compiles QuickJS for the device too
    sh tools/build-device.sh

Needs, besides the above:

- the aarch64 cross tools, `aarch64-linux-gnu-gcc` with its `nm`, `readelf` and `ar`
  (`sudo apt install gcc-aarch64-linux-gnu`)
- a musl toolchain at `~/musl-aarch64`. HOM3OS's own build makes it, so it comes with the source of `os/`
- Rust's target for the device (`rustup target add aarch64-unknown-linux-musl`, once)

This build has run on HOM3's own PC, not yet on a clean Ubuntu.

It builds `libhom3nfe.so`, checks that it links against nothing the device lacks and exports
its two entry points, and puts the build in a folder of its own:

    ~/hom3engine-builds/<date-time>-<sha8>/
        libhom3nfe.so  hom3os_screens.py  NOTICE  NOTICE-rust-library.html  SHA256SUMS  BUILD.txt
    ~/hom3engine-out  ->  the active build

No build is ever overwritten or deleted. `sh tools/builds.sh` lists them and checks their sums;
`sh tools/builds.sh use ID` and `sh tools/builds.sh back` move the link. HOM3OS's image build
reads through `~/hom3engine-out`.

Three optional settings, in the environment:

| Setting | Does |
|---|---|
| `HOM3_WALLPAPER=/path/picture.jpg` | That picture goes into the build as `wallpaper.jpg`, the picture behind the app on the device |
| `HOM3_WIN_OUT=/mnt/c/.../folder` | Under WSL: each build is also copied into a folder of its own there, and the two lines for HOM3OS's serial sender are printed |
| `HOM3_SEND_PS1=/mnt/c/.../send.ps1` | Where that sender is, when it is not beside the `HOM3_WIN_OUT` folder |

## One check by hand

Every check is a command of the PC program or a script in `tools/`, and `tools/build.sh` shows
how each is run. For example:

    HOM3_FONTS=$PWD/fonts client/target/release/hom3nfe textcheck fixtures/text/widths.tsv
    sh tools/mkwebfixtures.sh /tmp/certs && client/target/release/hom3nfe cryptocheck /tmp/certs
    client/target/release/hom3nfe glcheck fixtures/gl
    python3 tools/audit.py

## Remaking the fixtures

The values the checks hold the engine to are in `fixtures/`. They are remade only where the
reference they came from is, never in a build:

| Fixture | Made by | Needs |
|---|---|---|
| `fixtures/audio/*.wav` | `python3 -I tools/mkwavs.py fixtures/audio` | Python |
| `fixtures/audio/chrome.bin`, `index.txt` | `node tools/mkaudiofixtures.js` | Chromium, through Playwright |
| `fixtures/games/ops.wasm`, `ctl.wasm`, `random.bin` | `tools/mkwasmops.py`, `mkwasmctl.py`, `mkwasmrandom.py` | Python |
| `fixtures/games/wasm.txt` | `node tools/mkgamefixtures.js` (its first lines say how) | node (V8) |
| `fixtures/games/*.wasm` from the C files beside them | clang with `--target=wasm32` (the commands are at the top of `contract.c` and of `tools/mkgamefixtures.js`) | clang, wasm-ld |

The web window's test certificates are not among them. `tools/mkwebfixtures.sh` makes new ones, keys
and all, in `/tmp` for every run, so no key is kept here.

## A newer root list

`client/assets/roots.pem` is Mozilla's list, and Mozilla changes it a few times a year. On an up to
date Debian or Ubuntu PC, with the `certifi` package for Python:

    python3 tools/roots.py make /tmp/roots.pem /tmp/mozilla-roots.txt

It takes the certificates from the files of the system's `ca-certificates` package, has dpkg check
those files against the package's own sums, refuses any that certifi does not have too, and says
which of certifi's it left out. Read the names, then put the two files in `client/assets/` and
`tools/`, and bring the version, the date and the SHA-256 in `THIRD_PARTY_NOTICES.md` up to date.

Never copy `/etc/ssl/certs`. A company's or a network filter's own roots sit there beside
Mozilla's, and whoever holds their keys could pass as any site. `tools/audit.py` stops the build on
a certificate that is not in `tools/mozilla-roots.txt`.

## A newer QuickJS

`third_party/quickjs` holds the files of one upstream commit that the engine needs, and
`tools/quickjs.sha256` pins each of them. To move to another commit, change the files and their
lines together. For one run with another source, without changing either:

    HOM3_QJS_DIR=/path/to/its/source HOM3_QJS_ANY=1 sh tools/build.sh
