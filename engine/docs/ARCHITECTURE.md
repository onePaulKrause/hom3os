# Architecture

What is in this folder and how the parts meet. How each part behaves is in REFERENCE.md;
what the engine needs from the system under it is in OS-ABI.md.

## One source, two builds

`client/` is one Rust crate with no dependencies (the standard library only). It is built twice:

- **For the device**, as `libhom3nfe.so` (aarch64, musl). The HOM3 app's own Python process
  loads it through `ctypes` and calls `hom3nfe_start(port)` once; the engine then runs on its
  own threads inside that process. `hom3nfe_games()` runs the GAMES screen alone, with no app.
- **For the PC**, as the program `hom3nfe`: the same code behind commands that draw a page to a
  picture, run a scripted flow against a stand-in app, or run one of the checks
  (`client/src/main.rs`). Nothing in it needs a board.

Besides the Rust, the library holds QuickJS (C, compiled from its source in `third_party/quickjs/`),
a small C door in front of it (`client/js/hom3js.c`) and the page runtime that runs inside it
(`client/js/dom.js`).

## From the app to the screen

The app is a local web application. The engine is its only client on the device and talks to it
over loopback (`http.rs`: 127.0.0.1 and nowhere else).

1. **The door.** The app's unlock, login and setup pages are not drawn from their HTML. The
   view module (`server/hom3os_screens.py`, loaded into the app) answers for them with a small
   tree of native controls, which `view.rs` lays out and draws. The PIN goes from the engine
   to the app's own unlock endpoint; the session cookie stays in the engine's memory.
2. **Every other page** is the app's own HTML and CSS. `html.rs` builds the tree, `css.rs`
   works out every element's style, `layout.rs` places every box and line, and the result is
   painted into a frame in memory. Its scripts run in QuickJS against a document written for
   them (`client/js/dom.js`); when they change the page, it is laid out and drawn again.
3. **The frame** goes to HOM3OS's screen device (on the panel, only the rows that changed).
   Touches, keys and the mouse come back from the input devices and become taps, typing and
   scrolling (`app.rs`, free of any platform, drives all of it; `hom3os.rs` is the platform).

A page's canvases (2D and WebGL), its sound and its frames each have their own path beside
this one; REFERENCE.md describes them.

The web window (`browse.rs`) uses the same layout and painting for pages from outside sites,
with a network client of its own (`web.rs`) that shares nothing with the app's: other
connections, other cookies, no session, no page scripts.

## The files

### Entry and platform

| File | What it holds |
|---|---|
| `lib.rs` | The library's two entry points, the device's main loop, what is read from the board at start |
| `main.rs` | The PC program: every check and drawing command |
| `app.rs` | The engine's logic, free of any platform: what a tap, key or drag does, how pages are fetched, the door |
| `hom3os.rs` | HOM3OS's devices: screen, vsync, input, monitor, 2D block, sound |
| `screen.rs` | Which screen is the engine's, the panel or the monitor, and the mouse's dot |

### Pages

| File | What it holds |
|---|---|
| `html.rs` | HTML to a tree |
| `css.rs` | Stylesheets, selectors, the cascade, computed values |
| `layout.rs` | The layout engine: block and inline flow, flex, grid, tables, form controls, positioned boxes, painting |
| `xform.rs` | CSS transforms and 3D scenes |
| `svg.rs` | Inline SVG and SVG pictures |
| `view.rs`, `gfx.rs` | Native view trees laid out and drawn (the door, the engine's own screens); the canvas they draw on |
| `images.rs` | The app's pictures, fetched and kept |
| `theme.rs` | The app's five colour themes |
| `sky.rs` | The screensaver: the app's sky |
| `json.rs` | A JSON parser |

### Text and pictures

| File | What it holds |
|---|---|
| `ttf.rs` | TrueType parsing, kerning and ligature tables, glyph rasterising |
| `text.rs` | Faces and sizes, the glyph cache, text set and measured |
| `emoji.rs` | Colour emoji from a bitmap font |
| `font.rs` | Built-in fallback letters, used only when the image has no fonts |
| `pngdec.rs`, `jpegdec.rs`, `inflate.rs` | PNG, baseline JPEG, DEFLATE |

### Scripts

| File | What it holds |
|---|---|
| `client/js/dom.js` | The document page scripts run against: elements, styles, events, selectors, fetch, timers, storage, canvas, Web Audio, an HTMX subset |
| `client/js/hom3js.c` | The C door to QuickJS: only plain C types cross it |
| `js.rs` | The Rust side of that door |
| `pagejs.rs` | A page's scripts run against the live page; everything crosses as strings |

### Canvas

| File | What it holds |
|---|---|
| `games.rs` | A 2D canvas's frame, painted from recorded drawing commands |
| `gl.rs` | WebGL 1 and 2, drawn on the processor |
| `glsl.rs`, `glslc.rs`, `glslx.rs` | GLSL ES 3.00 and 1.00: parsed, checked, run |

### Sound

| File | What it holds |
|---|---|
| `audio.rs` | What every Web Audio node is made of: blocks of samples, parameter timelines |
| `audionode.rs` | The nodes, and one context's graph rendered 128 frames at a time |
| `audiofile.rs` | Sound files (WAV) decoded, and sample-rate conversion |
| `sound.rs` | The mixer, audio elements, and the device's thread |
| `soundcheck.rs` | The checks of what plays |

### The web window

| File | What it holds |
|---|---|
| `browse.rs` | The window: its bar, pages, links, forms, history, downloads |
| `web.rs` | Its network client: HTTP/1.1, connections, cookies, what it refuses |
| `url.rs` | Web addresses, parsed and resolved as browsers do |
| `tls.rs` | TLS 1.3 and 1.2 |
| `cert.rs`, `der.rs` | X.509 certificates: parsing, chains, names, dates, constraints |
| `x25519.rs`, `ecc.rs`, `rsa.rs`, `bn.rs` | Key exchange and signature checks |
| `sha2.rs`, `aes.rs`, `chacha.rs` | SHA-2, HMAC, HKDF; AES-GCM; ChaCha20-Poly1305 |
| `cryptocheck.rs`, `webguard.rs` | Their checks: standard vectors, and what a hostile page cannot do |
| `http.rs` | Not the window's: the engine's client for the app, loopback only |

### Game packs

| File | What it holds |
|---|---|
| `wasm.rs` | A WebAssembly decoder, validator and interpreter in safe Rust |
| `gamepack.rs` | The pack file: a ZIP, checked before anything in it is used |
| `gamerun.rs` | A game running on its own thread, and the eighteen calls it may make |
| `gamemenu.rs` | The GAMES screen |
| `gamecheck.rs` | Their checks |

## Beside the engine

- `server/hom3os_screens.py` is the view module. HOM3OS's image places it beside the app; the
  app itself is not changed. It loads the library, answers for the door with native view
  trees, and answers the engine's requests for a page (from this machine only) with the page
  itself and what each of its controls does. `server/tests/` holds its self-test and the test
  pages the checks draw.
- `model/` is a second implementation of layout and drawing, in Python. The Rust code is held
  to it pixel for pixel on every build, so a change to one that is not made to the other shows
  at once.
- `tools/` holds the build scripts and the checks, a stand-in for the app (`mockapp.py`) and test
  web sites (`websrv.py`). `fixtures/` holds what the checks read: test pages, recorded scenes, and
  the values Chromium and V8 gave for the same input.
- `fonts/` holds the faces the checks draw with. A device image carries its own copies.

## Rules the code keeps

`tools/audit.py` runs first on every build and stops it when one of these breaks:

- `unsafe` appears in `hom3os.rs` and `js.rs` only.
- `Cargo.toml` has no dependencies.
- Only `web.rs` opens a connection beyond the device. `http.rs` connects to 127.0.0.1 alone.
- The web window never uses the app's client, cookies or session, and never runs the app's
  page runtime.
- The web window goes over https first, asks before plain http, keeps cookies to https, never
  fetches an encrypted page's parts in the clear, and refuses the ports of other services.
- Certificates are never checked against a date earlier than the day the engine was cut.
- Only `hom3os.rs` opens the sound device, and nothing opens a microphone.
- No cookie or field value is printed, and the log names the window's sites by a code.
- A connection's keys are zeroed when it ends.
- QuickJS is the pinned source in `third_party/quickjs/`, and no build goes on without it.
- Every root certificate in `client/assets/roots.pem` is on Mozilla's list as another packager has
  it (`tools/mozilla-roots.txt`), and is named there as what it is.
- The screen's size is read at run time and fixed nowhere.
- The Python model and the Rust port share their constants and node types.

It also catches what a compiler would on a machine that has none: unbalanced brackets, a module
`lib.rs` does not declare, a call to a function that does not exist, a function defined twice.
