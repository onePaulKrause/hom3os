# Reference: how each part behaves

What each part of the engine does, what it does not do yet, and how to read what it prints.
"The checks" are the PC run, `sh tools/build.sh` (BUILDING.md); "the board" is a device running
HOM3OS; "the log" is what the engine writes to the app's console there, each line starting
`engine:`.

## The web window: HOM3's own browser

Made for the Portal's web mode (the app's own door to the web: its allowlist, its signed
session). The app doesn't open it there yet. Once open,
it covers the app with a bar and the site: x closes it, < and > go back and forward,
the address (a lock when the site proved who it is over TLS, "Not secure" for plain http; tap it
to type another; a bare name gets https), the arrow reloads (x stops while a page comes in).
Everything in it is the engine's own, standard library only: the network client (HTTP/1.1,
kept connections, gzip, chunked, redirects; a page's stylesheets and pictures six at a time,
each over a connection of its own, as browsers do), TLS 1.3 and 1.2 (X25519, P-256 and P-384 key
exchange; ChaCha20-Poly1305 first, AES-GCM; both worked out without tables keyed by secrets, so
their timing gives nothing away), the certificate checks (RSA and ECDSA signatures, chains to the
roots, names, dates, constraints), and the page's layout, stylesheets and pictures (PNG, JPEG).
Links, forms (GET, POST, every kind of field), Back and Forward with the pages as they were,
downloads asked for first. Closing it drops everything it held. A page cannot harm the engine:
nesting, stylesheets and selectors are bounded. Not yet: page scripts (they need the window in
a process of its own first), a site's CSS background pictures (one written into
the page as data: is drawn), WebP, GIF, web fonts, HTTP/2, a page that leaves out its html tag
(its text comes out pale, without margins); long pages are cut (16000 px, 4000
boxes), and a page brings in its first 200 pictures (32 MB at most). Pictures come into the
page as they arrive, the page laid out again at most four times a second while they do; once
decoded, a picture is kept while its page is shown (not decoded again for each change). The
checks cover all of it (`CRYPTO`, `TLS`, `WEB`, and `WEB GUARDS`: the worst a page can do);
`sh tools/webreal.sh` tries it on real sites.

What it gives away, and what it keeps out: an http address is tried over https first, and a site with no
https version opens over plain http only after a tap ("No secure version"), for that window
alone; no cookies over plain http, and a password over plain http asks first; an https page's
plain-http pictures and stylesheets go over https or not at all; ports of other services (mail
and the rest) are refused. The window calls itself a "basic browser" (no product, system or
chip), asks for pages in English (/etc/hom3os/web-language names other languages, such as
`de, en`), skips pictures that are only trackers, never runs the app's page scripts and holds
no app session. In the log a site is a code that changes every boot; the file
/etc/hom3os/web-log-names puts the names back while you look for a fault. A connection's keys
are wiped when it ends, every key mixes a second source of randomness, and certificates are
never checked against a date earlier than the day the engine was built.

What the window guarantees:

- It never sends the app's session or cookies, never starts the app's page scripts, and never
  connects to this device or its local network: local names are refused before any lookup,
  every address a name resolves to is checked before the connection (a local IPv4 address
  hidden inside an IPv6 one too), and so are the ports of other kinds of service (the Fetch
  standard's list).
- Every https connection is TLS 1.3 or 1.2 with ECDHE and an AEAD cipher. The certificate must
  chain to a root in /etc/hom3os/roots.pem (when the image has one) or the engine's own set
  (Mozilla's), name the site and be in date. There is no way to click past a bad certificate.
- Over plain http no cookies are kept or sent, and a form with a password asks before it
  sends. An https page's plain-http forms go over https first, like any address.
- Cookies are kept per window, for the site of the page shown only (no third-party cookies),
  in memory. Closing the window drops them, its pages, its connections and everything fetched.
- A file is saved only after the person says Save, into the folder the app named, never over
  another file. Its name loses path separators, control characters, leading dots and the
  characters that reverse text direction, so a name cannot fake its extension.
- A page cannot bring the engine down: nesting, attributes, stylesheets and selector work are
  bounded, and the worst cases are tried on every run of the checks (`WEB GUARDS`).

What it does not do yet, and matters for trust: it does not check whether a certificate has
been revoked, and it runs in the app's process (a process of its own is the wall it needs
before it may run a site's scripts).

## Layout: where the engine leaves its reference

The checks print `LAYOUT MATCH` or `LAYOUT DIFFER`. When it differs, the `DIFF h ...` lines give
each page's heights, and the `BOX page #N: ref ... | client ...` lines name the first block box
each page places differently (tag#id x y width height, reference then client).

## Text as a browser flows it

Inside a paragraph, buttons, fields, pictures, chips and other inline blocks sit among the
words on the same lines; a line breaks before or after one as before or after a word. Each
stands on the line's baseline as Chromium puts it (measured there): a field or select on its
line of text, a button or inline block on its last line (or its bottom edge when it has none
or clips its content), a checkbox, radio button or slider on the bottom of its border, a
picture on its bottom edge; `vertical-align` (middle, top, bottom, text-top, text-bottom, a
length) moves it. A line is as tall as what it holds and never less than one line of its
block's own text (its "strut": small words alone on a line still take the block's whole line
height); a box's height and baseline count in 64ths of a pixel, so a line with a 44 px button
or a chip in it is exactly as tall as Chrome's. An inline element with nothing in it still
stands in its line, its face and line height counted (Library's `artifacts` line, its empty
counter 16 px), its box shown when it has one; a line of nothing else has no height unless
the element has a box across (margin, border or padding at its sides), as Chromium counts it.
A run's face (family, weight, slant) is wholly its own style's. An inline element with a box
of its own (a `code` chip, a `kbd` key, a marked phrase) draws its background and border round
its words on each line, its padding and margins beside its first and last words; they do not
change the line's height.
`white-space: pre` keeps spaces and line ends and does not wrap (`<pre>` by default),
`pre-wrap` keeps them and wraps, `pre-line` keeps the line ends alone; a tab reaches the next
of every eight columns.

## Boxes as wide as a browser has them

A box sized by what is in it (a button's label, a chip, a menu, a badge, `width: fit-content`), the boxes
of a flexible row, and inline boxes follow the CSS rules a browser follows: a percentage inside a box
whose width comes from its content is no size there; `max-width` and `min-width` hold a box while it is
measured and while a row shares its room, and what one box may not take goes to the others; a row's boxes
shrink to their content even when each says a width; percentages are of the box around, once. Any element
is inline when its style says so (a menu's `li`, a form beside a form), and a link round blocks is laid out
as a browser splits it. The checks hold 509 boxes of two sample pages to the places Chromium 158 gave
them (`SIZES MATCH`, fixtures/fit.txt).

A picture whose address is one the app makes on the fly (a cover, a game's icon) is asked for when its
page is laid out and drawn a moment later. It is asked for again when a page opens a minute or more after.

## Text as a browser sets it

A page's text is set at its CSS size times the screen's scale, not rounded to a pixel (15 CSS
px on the 800-px panel: 19.5 px, not 20); each glyph advances by its own width at that size,
kerned as the face's kerning says (GPOS, else its old `kern` table), with the face's standard
ligatures (fi, fl, ff, unless letter-spacing is set), accents written after their letter
drawn over it; each glyph is placed to a quarter of a pixel, as a browser places it. A word
broken after its hyphen is kerned across the break while both parts are on one line. Line
heights are kept in 64ths of a pixel: a paragraph of lines 19.5 px apart is 19.5 px a line,
each line's top and baseline rounded where it falls. The leading is split as Chromium splits
it: the half above the text rounded down to a whole pixel, the rest below; a face whose
descent rounds down borrows a pixel from its ascent (Chromium on Linux at a scale above 1); a
line height written as a number is the font size, in 64ths of a pixel, times that number,
rounded down. Measured against Chromium (two faces, nine sizes, four line heights): all 72
baselines alike. The PC check `TEXT WIDTHS` holds 1750
texts (five faces, seven sizes) to the widths Chromium lays them out at. The engine's own
screens keep their whole-pixel text.

Each glyph's coverage is drawn through a browser's text gamma (Skia's, as Chromium sets it on
Linux: contrast 0.2, gamma 1.2), one table for each of eight luminances of the text's colour:
light words on dark come out a little fuller at their edges (a half-covered pixel draws as
0.56), dark words on light about as they are. A wholly see-through colour draws nothing; a
partly see-through one draws each glyph's coverage times its alpha, over what is under it.

`text-shadow` is drawn as Chromium draws it: under the words, the first shadow on top, each
glyph's own mask moved by the shadow's offset (across to a quarter of a pixel, down to a
pixel) and blurred by a Gaussian of half the blur (as Skia blurs a glyph: three box sums at
once for a blur of 4 px or more on the screen, its discrete Gaussian under that, none under
2/3 px), laid over glyph by glyph in the shadow's colour (its alpha; the text's colour when it
names none). One run of words on one line is one set of shadows, drawn before its words. A
shadow without blur is drawn as words are, with the text gamma; a blurred one without it.

## What a page's style draws round its boxes

`::before` and `::after` make boxes as a browser does (their `content` text, `attr()`, inline,
inline block, block or placed absolutely). Box shadows are drawn outside the box (inset ones
inside its padding box), each pixel by its distance from the shadow's edge, fading over the
blur on each side as Chromium's do. Dashed and dotted borders are drawn in Chromium's pieces.
Background layers are sized, placed and repeated as a browser does (`background-size`:
lengths, percentages, auto, cover, contain; `background-position` from either side, calc()
included; `background-repeat`: repeat, repeat-x/-y, no-repeat, round, space;
`background-origin`; `background-clip: content-box`, the box's colour with it). Gradients are
drawn as a browser draws them, layer over layer, each pixel mixed into what is under it:
linear ones at any angle or toward a corner, radial ones (circle or ellipse, sized by the
box's sides or corners or as written, centred where the page says, calc() too), repeating
ones, their stops where the page puts them (two places make a band), dithered as Chromium
dithers every gradient (Skia's 8 by 8 pattern under half a step, from the box's corner: a slow
gradient shows no bands). One tile over the box is drawn from the whole pixel nearest its
corner; a layer that repeats is tiled as Chromium tiles one: the tile painted once into a
picture of whole pixels (its size rounded up), laid over the box at its exact place and size,
each pixel mixed from the four picture pixels about it (the app's grid of 1 px lines in 32 px
tiles: one pixel wide, shared between two by where it falls). A layer fixed to the screen
(`background-attachment: fixed`) is placed against the screen; html's or body's (the
celestial theme's starfield) is drawn apart, the page laid over it, and stays still while the
page scrolls (such a page's frames are drawn whole, not moved). A page's
`100vh`, its media queries and its scripts' `innerHeight` are the height it is shown in, under
the system band and the engine's bar. A grid's flexible columns share the row exactly (twelve
columns spanned together are the whole row), and an empty block's margins meet the ones
around it (the space between is the largest, not their sum). A see-through background (a
colour with alpha) is mixed into what is already drawn under the box, as a browser lays it:
words, a picture or another box show through it (the Parlor's hint under its pad), its corners
rounded and its border with it. `filter: drop-shadow` lays a blurred, moved, tinted copy of what
the box covers under it, as Chromium does (a Gaussian whose deviation is the blur): the HOM3
mark's glow. A border that names a variable nothing sets (`1px solid var(--rule-dim)`) is no
border, as in a browser: Comms' send forms lose the browser's frame round their fields.

## Page mode: the app's pages as the app draws them

In page mode a page is drawn by the engine's layout engine from the app's own HTML and CSS (its
header, tabs, colours, icons), with every control working: links, buttons, forms, fields, file
choosers. The door (the login, unlock and setup pages) stays native.

Given the app's source tree (`HOM3_DEVTREE`), the checks print `PAGE MODE: N of M pages drawn
as the app draws them` and, under it, `BRIDGE: N of M controls carry their action on the real
page`: every control the engine can act on (links, buttons, fields, uploads) must also act in
page mode; the `bridge` lines under it name the pages still short and a few of their controls.

## The gap map

Given the app's source tree, the checks print `INVENTORY: N gaps over N pages (engine N, app N)`
and the top of the ranked list (`inv  pages  owner  gap`): everything in the app's pages the
engine drops, approximates or cannot run, each with whose it is to close. Pages are read as the
board renders them (their layout and includes). The whole map, every page named, is written to
`~/engine-inventory.txt`. A `SHRANK:` line names a page that lost most of its native content
since the last run: that is a regression.

## The screensaver: the app's sky

After two minutes without a touch or key, the panel and the monitor show the app's own sky
(its STARS page, "stand under your sky"), drawn by the engine: facing south and looking up,
the sky's colour by the Sun, the stars in their colours twinkling, the Milky Way, the
constellation lines and names, N E S W on the horizon, the planets and the Moon named, a
shooting star now and then. Any touch or key brings the page back, and that touch does
nothing else. The screen dims after half an hour without a touch and goes off after two hours.
The positions come from the app, the same functions its STARS page uses: positions only, the
location never leaves the app. Without a location set in the app, the sky is the equator's.
If the sky cannot be fetched, the screen says "the sky is not available yet" with the reason
under it, and the board log has an `engine: sky:` line with the same reason. At the app's start
the log says `[hom3os_screens] /ui/sky: ready` (or why not).

## JavaScript: QuickJS

The checks print `DOMTEST PASS (90 checks)`: the page runtime (client/js/dom.js) that the app's
own scripts will run against: the page as a live document (its elements, styles, classes,
events, selectors, innerHTML), with fetch, timers, location and alerts as messages to the
engine. Its test drives it as the engine will, on app-shaped pages (Comms' Connect sending and
writing its status, Library's search building its results, Helm's panel, navigation, a timer,
a field taking the keyboard and its keys, Enter sending a form, a menu closing on a tap outside).
Without node on this PC the line says so and nothing stops.

`sh tools/build.sh` prints, in order (in its 3/5):
- `QUICKJS: third_party/quickjs version 2026-06-04 sha256 86d68f1666da0818... (pinned), 5 source file(s)`
- `QUICKJS PC: compiled, ran: sum 5050 hom3 2,4,6 123 promise 7` (QuickJS works on this PC)
- `QUICKJS DEVICE: compiled for the device (N objects, archived with aarch64-linux-gnu-ar)`
- `JavaScript: the engine runs the app's scripts with QuickJS (0 warnings)`
and the device build prints `JavaScript: the device engine has QuickJS`.

The source is in this folder: third_party/quickjs holds the files the engine needs from QuickJS's
upstream commit e585640ffa2cf88ce7c2d587583c6fe15928ec2f (Nov 10 2026), unchanged. The build
compiles only those, after checking each against its SHA-256 in tools/quickjs.sha256. A file that
is missing, changed or not on that list stops the build (`QUICKJS: STOP: ...`), and so does a
QuickJS that will not compile, link or answer its probe: an engine without JavaScript never
reaches the board (the device build stops too). A different QuickJS on purpose, for one run by
hand: `HOM3_QJS_DIR=<its source> HOM3_QJS_ANY=1 sh tools/build.sh`; to keep one, change its files
and their lines in tools/quickjs.sha256 together.

On the board, page mode with JavaScript: the app's own scripts and its HTMX (the engine's own
subset: hx-get/post/put/patch/delete, load, every, click, change, submit, keyup changed delay,
targets, every swap style, out of band, HX-Redirect) run on every page but the door. Given the
app's source tree, the checks print `PAGE MODE WITH JAVASCRIPT: N of M` beside `PAGE MODE`. The
log says `engine: page layout: …` for any row squeezed narrower than its
content (4 or more boxes under 100 px side by side), naming the box and its CSS, and for any
sentence squeezed into a strip (five lines or more in under 110 px), naming the boxes around it.
Each is printed once per page visit.
Any of the QUICKJS lines that names an error instead stops the build.

A page's scripts also measure what the engine laid out (an element's box, its scroll sizes and
offsets; a ResizeObserver hears its size), scroll a box or the page (scrollTop, scrollTo,
scrollIntoView: the app's tab strip brings the open tab into view), take the finger for
themselves (pointer, mouse and touch events with capture: the tab strip's drag to reorder),
copy and paste (navigator.clipboard, execCommand copy; Ctrl+C and Ctrl+V on a USB keyboard; the
engine's own clipboard, this device only), and write numbers and dates as a browser in en-US
does (toLocaleString, Intl). A promise nobody catches is named in the log. The checks'
`PAGE SCRIPTS PASS` covers all of it with the engine itself, on this repository's test pages,
and a table a script builds from data (the app's research table): drawn, measured and tapped;
and two pages that draw (3D, and a 2D face with glows), their colours checked at set places.

With QuickJS built in, the board runs the app's own scripts on page mode's
pages: a tap on an element its scripts handle runs the handler; a tap on a text field gives it
the keyboard (outlined, with a caret) and each key goes to the document as a browser sends it
(keydown, the text changed, input, keyup; Enter sends the field's form or is left to the page's
own handler; a tap elsewhere gives the keyboard back); their timers run, their requests go to the app with the session (this
device only), and the page they change is drawn again. The board log says
`engine: page scripts running on /page (N of its own files)`, each address its scripts ask
for once while the page is shown, with its answer (`engine: page script fetch GET
/partials/vitals (200)`; a page that polls does not add a line every few seconds), every
request that changes something (`POST`, `PUT`, `DELETE`), every request that fails
(`... failed: 404`, or why), and what the scripts log or fail on. An answer that took a second
or more says how long.

The engine's JavaScript comes from QuickJS (MIT licence), built from the pinned source (above);
its licence is in THIRD_PARTY_NOTICES.md, which travels with every build.

## Games and drawings: a page's canvas

A page's scripts draw on a canvas in 2D or in 3D; the engine keeps each canvas's picture and
shows it filling the canvas's box on the page, as a browser does, under what the page lays over
it (a field, buttons, labels) and under what is pinned (the bar). It gives the page the canvas's
place, touches on it (pointer, mouse and touch events, a click for a tap, at the place the page
measures) and keys: a keyboard's, or the pad of arrows, A for Space and B for Enter over the
bottom of the canvas where there is none and the page listens for those keys. No pad covers a
canvas that takes taps itself (LastLight's shore, the Arcade's falling blocks with their own
touch buttons, the card games). A key or a tap shorter than one of the page's frames still
reaches it: its release waits for the page's next frame (250 ms at most), so a slow 3D page
sees the key held. A touch is the canvas's where a tap would reach it: a field, a button or a
dialog the page lays over the canvas takes its own taps (First Mate's lock). Keys go to the
field that has the keyboard, else to the page's own key handlers.
A page that changes while it is shown (a marker moving every frame) is laid out again beside
the frames, on a thread of its own: its canvases keep moving and taking keys meanwhile, and the
page around them follows a few times a second.
Every canvas with a box of its own is shown (up to nine a page); a canvas on a
layer that ignores taps (a theme's star or ember background) or a hidden one is not, and stops
being recorded after a moment. Pages are told this screen prefers reduced motion.

**2D** (the Arcade's games, First Mate's face on the Avatar page): the page runtime records
rectangles, paths, outlines, text and gradient fills (along a line or between two circles,
with their stops) with the transforms in force; the engine's game frame (games.rs) paints
them. Where nothing solid is drawn, or the canvas was cleared, the page shows through, as in a
browser. A canvas drawn once as the page loads is shown too. Not built: pictures drawn into a
canvas (drawImage), gradients round a point, outlines and text in a gradient (their first
colour is used), clipping, shadows, and reading pixels back.

**3D** (WebGL 1 and 2: Stars, Lastlight): the page runtime records every WebGL call as a line;
the engine (gl.rs, with glsl.rs, glslc.rs and glslx.rs for the shaders) plays them itself, on
the processor: no graphics driver, nothing outside the engine. Shaders in GLSL ES 3.00 and
1.00; triangles, lines and points as a browser's software WebGL draws them; depth, blending,
scissor, culling; textures of bytes, floats and half floats, in the fragment and the vertex
shader; drawing into a texture; instanced draws. The log says, for each 3D canvas,
`engine: page canvas WxH on /page: its drawing shown in its box (3D, drawn by the engine)` and
`engine: page 3d: WxH on /page: N ms a frame (D draws)` at its 1st, 30th and 120th frame and
now and then after. When frames average over 45 ms the canvas is drawn at 6, 4, 3 or 2 eighths
of its size and shown scaled up (`engine: page 3d: 960x540 drawn at 4/8 of its size from here,
to keep it moving (N ms a frame before)`), and back up when they come quickly. Two settings
for trying things on the PC: `HOM3_GL_THREADS=n` (1 to 4 threads share a draw; the picture is
the same) and `HOM3_GL_SCALE=f` (a fixed part of the size, such as 0.5; no stepping).
Not built, each named in the log (`engine: page 3d: ...`) when a page uses it: textures from
pictures (an image, a canvas or a video given to texImage2D), smaller copies of textures
(mipmaps), cube and 3D textures, reading pixels back, drawing into a texture of floats, more
than one colour target, stencil, smoothed edges, uniform blocks.

The checks' `GLMATH PASS` holds the shaders' arithmetic (sin, cos, exp, pow and the rest) to
double precision; `GL PASS (35 scenes: ...)` plays 35 recorded scenes (fixtures/gl: what a
page's calls were) through the engine built on this PC: 12 of shaders that check themselves
(585 checks of the shader language, each a green strip when true) and 23 pictures compared
with the ones Chromium drew of the same calls. A failing one is named in a `glcheck FAIL` line.

## Game packs: the GAMES screen

A game pack is one file, `<id>.h3game`: a ZIP with `game.json`, the game as a WebAssembly module
(`game.wasm`), `icon.png`, its data files and its source. The engine runs the module itself, with an
interpreter of its own (client/src/wasm.rs, safe Rust, no crates), in a sandbox: the game gets its
picture, sound, controls, its own files and its own saves, and nothing else of the device. The same
file plays in the app's Arcade in a browser on any PC.

**Opening GAMES.** Ctrl+G on a USB keyboard, or Pages -> Games, over the app; or without the app
(`/usr/bin/python3 /app/hom3os_screens.py games`: what HOM3OS runs to show it with no app,
OS-ABI.md). `<` at the top left closes it. A page's link to `/arcade/play/<id>` plays that pack
here at once when it is on the device, and leaving goes back to the page.

**The screen.** Tiles of what is installed and what is on USB sticks (`*.h3game` at a stick's top or in
its `games` folder). A tile opens the game's page: PLAY, INSTALL (from a stick), UPDATE, REMOVE, CLEAR
SAVES. A pack plays from the stick without being installed. Every pack is checked before it is offered:
its table, sizes, names, CRCs, `game.json`, and that its module asks only for what games get.

**Playing.** On the panel the picture is at the top and the pad under it (or beside it on a wide screen):
a stick and up to six round buttons and eight small ones, as `game.json` says, several fingers at once.
A USB keyboard and mouse work as on a PC; the mouse turns the view in a game that looks around. With a
monitor as the screen the picture is on the monitor and the panel is the pad. PAUSE at the top (F12)
shows RESUME, SOUND, RESTART, QUIT GAME and a line of numbers: the pictures of the last second, and the
milliseconds of work a picture took, on average and at most. A game that crashes or hangs is stopped with
the reason; the engine goes on.

**Where things are.** Packs in `HOM3_GAMES_DIR` (HOM3OS sets it), else `games` in the app's data folder
(`/app/data/games`), each up to `HOM3_GAMES_MAX_MIB` (else 16 MiB). Saves in `saves/<id>/` there: 8 MiB
and 64 files a game. The app's own store uses the same folder.

**What a game is.** `h3_init()` once, then `h3_frame()` at its rate (60 a second unless `game.json` says
another); eighteen calls: its picture, events, clock, chance, sound, files, arguments, a log line, leaving.
The checks' own game (`fixtures/games/contract.c`) tries every one.

In the log:

    engine: games: installed in /app/data/games (packs of up to 16 MiB), USB sticks under /media
    engine: games: 1 installed, 1 on USB
    engine: game cornerstone: Cornerstone 1.0 loaded in 9 ms (10905 instructions, 1 MiB of memory, up to 16)
    engine: games: cornerstone paused; 60 frames in the last second, 4.10 ms of work a frame (7.80 ms at most)
    engine: games: stopped: ... (another program has the screen: ...)   (started without the app while the app runs)

## Sound: a page's Web Audio and audio elements

The engine makes the pages' sound itself. A page's scripts use Web Audio and audio elements as
in a browser; the page runtime passes each call to the engine's mixer (client/src/sound.rs),
which renders every page's sound as Chromium's Web Audio would, 128 frames at a time, and mixes
it to one 48000 Hz stereo stream. A page's sound stops when the page goes.

The checks print four lines:
- `AUDIO MATCH (140 sounds, 7 read-backs and 11 decoded files against Chromium's, 527911
  samples)`: 140 scripts (fixtures/audio/cases.js: every node and every way a parameter can
  move, then UI and game sounds made of them) are rendered by the engine through its own page
  runtime and held, sample by sample, to what Chromium 158 rendered from the same scripts; 7
  of them also read numbers back once rendered (an analyser's time and frequency data as
  floats and bytes, a filter's response), held to Chromium's numbers; 11 WAV files in every
  sample kind and at several rates are decoded and held to Chromium's decodeAudioData. A
  sample may differ by a ten-thousandth of full scale and what a fiftieth of a frame's shift
  would make. Of the 158: 78 the same to the last bit, 67 within a millionth, 11 within ten
  millionths, two (an oscillator stepping between pitches, a delay swept by an oscillator) at
  six hundred-thousandths.
- `AUDIO PLAY PASS (37 checks)`: live sound under a clock the check drives: a context's beep
  and its `ended` event; an `<audio>` in the page; `new Audio()` on a 44100 Hz file, from a
  data: address, looping, at twice the speed, played into a context's graph; volume, mute,
  pause and going on; what a page hears for a file that is not there, is no sound, or is a
  kind not built; every factory, constructor, property and call of Web Audio and audio
  elements a script may touch, none throwing. What leaves the mixer is checked frame for
  frame.
- `AUDIO DEVICE PASS (29 checks)`: the mixer's side of `/dev/hom3/sound` against a stand-in:
  which output it chooses, the screen moving, an output unplugged while it plays, a device
  that refuses, one that never waits, one that tells how much it has played.
- `AUDIO THREAD PASS (10 checks)`: a page's beeps through the device's own thread to the
  bytes the stand-in is handed; the thread resting and waking; the device failing under it.
Nothing is heard on the PC: the checks read the samples.

What plays:
- **Web Audio**: AudioContext (running from the start, 48000 Hz) and OfflineAudioContext;
  oscillators (the four shapes and custom waves), buffer sources (rate, detune, loops, played
  backwards), constant sources; gain, delay, biquad filters (all eight), stereo panner, wave
  shaper, dynamics compressor, convolver, channel splitter and merger, analyser;
  `createMediaElementSource`; every parameter's automation (set, linear and exponential ramps,
  target, curve, cancel, cancel and hold) at either rate, and a node driving another's
  parameter; `decodeAudioData`; `ended` events.
- **Audio elements** (`<audio>`, `new Audio()`): `play()` with its promise, `pause()`,
  `currentTime`, `duration`, `volume`, `muted`, `loop`, `playbackRate`, `load()`,
  `canPlayType`, and the events a browser sends (loadedmetadata, canplaythrough, play,
  playing, timeupdate, pause, ended, error). The file comes from this device (the app), a
  data: address or a blob.
- **Files**: WAV (8, 16, 24 and 32-bit, float, A-law, mu-law; any rate; up to 8 MiB, the
  limit of a page's fetch). An address ending in .mp3, .ogg and the like is not fetched: the
  page gets the error a browser gives for a kind it cannot play, and the log names the file.

The device (OS-ABI.md has the calls): the engine opens `/dev/hom3/sound` when it
starts and its log says `engine: sound: playing on HDMI (outputs present: HDMI); device 0x...,
ring 4 x 1024 frames, 48000 Hz stereo`, or `engine: sound: /dev/hom3/sound did not open
(...): the pages' sound is made and dropped`. Without the device everything runs the same,
unheard: a page's clock, its `ended` events and its timing do not depend on it. The sound
leaves by the monitor's HDMI while the monitor is the screen, else the speaker, else the
jack, else HDMI, and follows the screen when it moves (`engine: sound: playing on ...`). The
device is kept holding its ring (at most 4096 frames when it tells how much it has played), so
a sound is heard that long after a page asks for it; while nothing sounds, nothing is written.

Not built yet (a page that asks is told once in the log, `engine: page script: sound: ...`):
MP3, Ogg, AAC, FLAC and Opus files; streams; the buttons of `<audio controls>` (the player is
drawn; a page's own buttons work); 3D panning (PannerNode passes its sound through); IIR
filters; a wave shaper's oversampling; script processor and worklet nodes; more than two
channels; video; an offline context's suspend; keeping pitch at another `playbackRate`;
speech (speechSynthesis, SpeechRecognition) and the microphone.

The fixtures are remade where Chromium is, never on the board or in a build:
`python3 -I tools/mkwavs.py fixtures/audio` writes the WAV files that are not there yet, and
`NODE_PATH=<where playwright is> node tools/mkaudiofixtures.js` has Chromium render and decode
everything again (chrome.bin, index.txt). The rendering follows Chromium's own Web Audio
closely enough that its licence travels with the engine (THIRD_PARTY_NOTICES.md).

## Frames, sliders and icons

**Frames.** A page of this device shown in an iframe (First Mate's panel) is drawn in the box
the page's layout gives the frame, as its own page: its scripts, canvas, fields and buttons, up
to four frames a page. A tap goes to the frame under the finger; keys go to the frame touched
last, or whose field has the keyboard, until a tap lands on the page around it. A frame pinned
to the screen (a corner panel) rises above the keyboard while its field has it; a frame in a
column that grows (the panel's flex: 1) takes the height left. A frame of another site stays
an empty box: the app's pages never load the web.

**Sliders.** `<input type="range">` is drawn as a browser draws it (track, filled part, thumb)
and follows the finger or the mouse: the page hears `input` while it moves and `change` when
it is let go, in the slider's own steps between its min and max.

**Checkboxes and radio buttons** are drawn as Chromium's own theme paints them (a white face,
a grey edge, a blue fill with a white check or a blue ring and dot, greyed when disabled), in
the page's `accent-color` when it gives one; `appearance: none` leaves the box to the page.
Where a page offers a dark `color-scheme` (the property, or its `<meta name="color-scheme">`;
the panel prefers dark), the browser's controls are in Chromium's dark colours (dark grey faces
and fields, white words, a light blue accent) and the page's canvas and text are the browser's
dark ones.

**Faded, round, fitted.** `opacity` below 1 fades a box as a browser does (the whole box
drawn, then mixed into what is under it); words in a see-through colour (rgba) are blended
over whatever is under them, as a browser blends them. `border-radius` in lengths and percentages (50%: a circle), and round
corners cut what is inside them (`overflow: hidden`, a picture's own corners). A picture keeps
its `object-fit` (cover, contain, none) and fills a box whose height is given as a percentage.

**Icons and pictures.** SVG icons from a sprite (`<svg><use href="#play">`, from the page or an
.svg file of the app), SVG pictures in `<img>` (files and data: addresses), CSS mask-image (an
icon shaped by an SVG, painted in the box's colour) and background-image with its size,
position and repeat. SVG strokes have their ends and corners as Skia strokes them (`stroke-linecap`,
`stroke-linejoin`, `stroke-miterlimit`). An svg's or an image's width and height attributes
are its CSS width and height; a picture with no width set is as wide as itself, or as its
height times its shape. Words stay whole on their line unless the page lets them break (overflow-wrap,
word-break), and a button with `font: inherit` takes its parent's font, as in a browser.
A number field (inputmode numeric, type number) gets the number keyboard.

**Fields and selects** are as wide as Chromium makes them when the page gives no width
(measured at the panel's scale: 156 fields, three faces, sizes 10 to 24 px): a text field its
`size` (20) characters of its face's average width (rounded to the pixel when that rounds it
up), less one, and the reach of its glyphs; a select its longest option and the browser's own
room round it, whatever padding the page gives it: 4 px before, 16 after (its arrow's), 1 above
and below, in whole pixels of the screen. A select's arrow is Chromium's: a thin chevron in its
text's colour, 8 px across, 2 screen pixels thick. Words too long for a field or a select are
cut off at its edge, as a browser cuts them (no `...`). A field's or button's 2 px border is what
the browser's comes to on the screen (whole pixels), so they stand as tall. A text box shows
Chromium's resize grip in its corner (two dark and two light diagonals) unless `resize: none`.

**Turned boxes.** `transform` with any of its functions (translate, scale, rotate, skew, matrix,
and in 3D rotateX/Y, rotate3d, translateZ, matrix3d, perspective()), about its
`transform-origin`, in the `perspective` of its parent box (`perspective-origin`): the box and
everything in it drawn flat on a layer, then laid on the page through that matrix, smoothly
(Library's room: its left wall and floor in perspective; Helm's compass needle turned to the
heading). A box turned to show its back with `backface-visibility: hidden` is not drawn, nor
one turned edge-on. Its tap regions move with it (to the bounds of where it is drawn). An SVG
keeps its `preserveAspectRatio`. A box placed absolutely inside a box that clips is clipped by
it, down the page too (the Parlor's search box, taller than its bar, cut at the room's top).

**3D scenes.** Under a box with `transform-style: preserve-3d` its turned boxes keep their depth
in one scene (the Parlor's room: walls, floor, the status totem, what hangs on them): each is
drawn on a layer of its own and laid on the screen through its whole matrix (its parents' turns
and the scene's perspective), the one nearest the eye shown at each pixel, where they cut
through each other too. A box that clips or fades (`overflow`, `opacity`) flattens what is in
it, as a browser does. A wall larger than the screen is drawn in parts; each pixel takes one
point of its layer, as Chromium's does (a far wall's 1 px lines break into dots in both). A face
turned away is neither drawn nor tapped (Chrome still reports its box to scripts; the engine
reports none).

**Audio.** `<audio controls>` is drawn as Chromium draws its player: a pill 54 px high (300 px
across unless the page sizes it) with play, `0:00 / 0:00`, the timeline, the speaker and the
menu dots, fewer of them when it is narrow, as a browser drops them. The player's own buttons
do not act yet (it shows as a browser shows it before anything has loaded); the element
itself plays when the page's scripts tell it to (Sound, above). Without `controls` an audio
element takes no room, as in a browser.

**Grids and clipping.** A grid given a height shares what its rows leave of it among them (its
auto rows stretch, and their items with them), as a browser's does. Rows written out
(`grid-template-rows`, with `repeat` and `minmax`) are that tall; items put on rows
(`grid-row: 2`, `1 / span 2`) go there first, the rest in the free cells after them; each item
sits in its cell as `place-items`, `justify-items`, `justify-self` and `align-self` say (the
Parlor's pad: its arrows centred in their 44 px cells). Words loose in a grid are an item of
their own. A grid whose columns are all lengths is as wide as them and their gaps. A box of a
set height that only clips (`overflow: hidden`) keeps that height; one that scrolls (`auto`,
`scroll`) and would be screen-sized takes its content's height so the page scrolls instead,
except inside a box that clips at a set height. Lengths in `ch`, `ex`, `vmin`, `vmax`, the
small, large and dynamic viewport units, `cm`, `mm`, `q`, `in` and `pc` as a browser takes them.

**Exact layout.** Boxes are placed as Chromium places them, in 64ths of a pixel: each box's
edges, margins, padding and lines kept exact down the page and across a flex row (18 CSS px of
padding is 23.4 on the panel, not 23), and each edge rounded to the pixel where it falls, so
a long page or a strip of 33 tabs ends where Chrome's does instead of drifting a little at
every box. A flex row's own width is its items' exact sum, rounded up once, and an item of words
shrinks to their exact width (the top bar's figures). `aspect-ratio` gives a box with no
height of its own its height from its width (the box `box-sizing` names): a picture or a box
that scrolls is that tall, any other at least that tall; with `auto` a loaded image's or an
svg's own shape comes first (a canvas's gives way, as in Chromium). Last Light's play area,
the media tiles. A one-line row's
line is as tall as the row: an item taller than it overflows both sides alike (a 44 px button
centred on a 28 px bar). A row too full to shrink further keeps its `justify-content: center`
(it overflows both ends) or `flex-end`. A wrapping row taller than its lines shares what is
left by `align-content` (normal: every line grows by an equal share); `order` places flex and
grid items. A row that scrolls sideways and snaps to its items (`scroll-snap-type: x`) starts
at its first item that snaps, as a browser starts it (within a third of its width for
proximity). The `font` shorthand resets the font's parts said before it (a field's
`font: 12px monospace` over a sheet's 16 px). A number field with a min and a max is as many
characters wide as they take, plus its spin buttons (15 px). An absolutely placed inline
element is as wide as its words; an absolutely placed box sized by its content is never
narrower than its content can go (the Parlor's hint, one line that may not wrap); a box that
centres its content (a button taller than its
words) stands on the line by its words' baseline where they are drawn.

## The screen: panel or monitor
With a panel, the panel is the screen and a monitor shows the page laid out for its width. A
board with no panel uses the monitor as the screen: the app laid out for it, the mouse drawn
as a small green dot. Unplugged there, nothing is drawn until a monitor is back
(`engine: screen: the monitor is gone and this board has no panel ...`); the page stays laid
out for that monitor, and one of the same size shows it as it was (`engine: screen: the monitor
is back ...`; a different size lays it out again). Ctrl+M switches a board that has both; the choice is kept in
/etc/hom3os/screen (`auto`, `monitor` or `panel`). A monitor is drawn at its own scale, the copy
and the screen alike: one CSS px to one of its px up to 1080 lines, 1.25 at 1440 lines, 2 at
4K. OS-ABI.md lists what the engine would use from HOM3OS beyond this (the mouse in the
monitor's range, the monitor's size in millimetres, a smaller surface for 4K).

## Boards: one engine for all
One build goes to every board. It has run on the Orange Pi 5 Plus (an 800 x 1280 panel) and the
Forlinx OK3588-C (a monitor only). At start the engine reads what
differs: the panel or none and its glass (/etc/hom3/caps.json), its size and timing, the monitor
and its mode, keyboard and mouse, the 2D block's copy (proved against the CPU before it is
used). The checks draw the stand-in app on each screen a board can have: an 800 x 1280 panel,
and monitors at 1360 x 768, 1920 x 1080, 2560 x 1440 and 4K (`MONITORS PASS`). Each board's log
has an `engine: board:` line: what caps.json holds, and the board's name when it gives one.

## What pages store

localStorage is kept between pages and across restarts in /etc/hom3os/page-store.json
(HOM3_PAGE_STORE names another file); sessionStorage is kept between pages until the engine
restarts. On a first run the file holds one choice, `h3.kbd.mode` = `off`: the app's own touch
keyboard off, because the engine has the keyboard here. Settings > Deck overlay > Touch keyboard
changes it; deleting the file starts over.

## What the checks print

The last line says it all. The lines before it, when everything is right:

    AUDIT PASS (82 checks) . VIEWS SELFTEST PASS (178 checks) . DOMTEST PASS (90 checks)
    LAYOUT REFERENCE: 52 pages laid out . PIXELS MATCH (46 cases) . BLIT EXACT (10 scrolls)
    BACKDROP STILL . TEXT WIDTHS MATCH (1750 texts) . HTML TREES MATCH . CSS MATCH
    LAYOUT MATCH (40 pages) . SIZES MATCH (509 boxes) . GLMATH PASS . GL PASS (35 scenes)
    MOCK CHECK PASS (30 routes) . SCRIPT PASS (110 checks) . SCREEN PASS (56 checks)
    MONITORS PASS (109 checks on each) . TEST CERTIFICATES made . CRYPTO PASS (144 checks)
    TLS PASS (27 connections) . WEB PASS (118 checks) . WEB GUARDS PASS (25)
    AUDIO MATCH (140 sounds) . AUDIO PLAY PASS . AUDIO DEVICE PASS . AUDIO THREAD PASS
    GAMES WASM MATCH . GAMES PACKS PASS (25) . GAMES PLAY PASS (23) . GAMES SCREEN PASS (428)
    PAGE SCRIPTS PASS (158 checks) . APP PAGES: N of N drawn with empty data

Without node, DOMTEST says `node is not on this PC`. Without Jinja for Python, VIEWS SELFTEST says
`146 checks; jinja2 pass skipped`. Without the app's source tree, TEMPLATES and APP PAGES say so and
are skipped. With it, APP PAGES draws every page of the app with its scripts running and no data; the
lines under it name scripts that failed on empty data, as they would in a browser with an empty app.
Only `STOPPED on /page` stops the run. `LAYOUT DIFFER` or `CSS DIFFER` with `DIFF` or `BOX` lines does
not stop it either.
