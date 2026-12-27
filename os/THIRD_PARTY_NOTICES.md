# Parts made by others: os

HOM3OS is published under [LICENSE.txt](../LICENSE.txt). The parts below aren't HOM3's. Each keeps its
own license.

## In this folder

| Where | What it is | License | From |
|---|---|---|---|
| `src/font.rs`, `assets/ui.alpha`, `assets/title.alpha`, `assets/small.alpha` | The letters in the kernel, drawn as pictures from DejaVu Sans 2.37 and its bold by `tools/gen_font.py` | Bitstream Vera and Arev terms, below | <https://dejavu-fonts.github.io> |
| `src/words.rs` | Verses from the World English Bible | Public domain | <https://worldenglish.bible> |
| `src/rtc.rs`, `build.rs` | The count of days between a date and 1970, after Howard Hinnant's date algorithms | Public domain | <https://howardhinnant.github.io/date_algorithms.html> |

No other file here has somebody else's work in it. Where a file's first lines name Linux or U-Boot as
the place an address, a bit or an order of steps was looked up, the fact is from there and the code is
HOM3's own. There are no patches to U-Boot or Linux in this folder: `boot/settings.txt` changes U-Boot's
settings, not its code.

## Fetched when you build

| Part | What it does | Version | License | From |
|---|---|---|---|---|
| Rust's compiler and its `core` library | Compiles the kernel. `core` ends up inside it | `rust-toolchain.toml` | MIT or Apache-2.0 | <https://www.rust-lang.org> |
| U-Boot | Starts the board | `boot/pins.txt` | GPL-2.0-or-later | <https://source.denx.de/u-boot/u-boot> |
| The board's device tree | Says what is on the board | with U-Boot | GPL-2.0-or-later or MIT, used here under MIT | Linux, as U-Boot's source carries it in `dts/upstream` |
| Rockchip's memory start-up and BL31 | Start the chip. Closed: no RK3588 starts without them | `boot/pins.txt` | Rockchip's own terms, in its repository | <https://github.com/rockchip-linux/rkbin> |

`app/build.sh` fetches what the HOM3 app needs: Python with musl, OpenSSL, zlib, SQLite and libffi, the app's Python
packages, two fonts, and the app itself. [app/pins.txt](app/pins.txt) and [app/packages.txt](app/packages.txt) name
each with its version and its address. With what it builds it writes a list of its own, `app/out/THIRD_PARTY_NOTICES.md`:
every part, its license and the license's text.

`app/gcc-exception.txt` is a license text for that list. GCC's runtime libraries, which some of the Python packages
bring, are under the GPL's version 3 with that exception. Nothing in this folder is.

## In the finished images

Every official image from [hom3.org](https://hom3.org/os.html#images) has a list of its own, with a version, a source
and a license text for every part: `THIRD_PARTY_NOTICES.md` on the card's first partition. For U-Boot's complete
source, as built into an image, write to contact@hom3.org within three years of that image's release, and we send it.

HOM3 Linux isn't on this image: there is no Linux on it.

## License texts

### DejaVu Sans

    Fonts are (c) Bitstream (see below). DejaVu changes are in public domain. Glyphs imported from Arev fonts are (c) Tavmjung Bah (see below)

    Bitstream Vera Fonts Copyright
    ------------------------------

    Copyright (c) 2003 by Bitstream, Inc. All Rights Reserved. Bitstream Vera is
    a trademark of Bitstream, Inc.

    Permission is hereby granted, free of charge, to any person obtaining a copy
    of the fonts accompanying this license ("Fonts") and associated
    documentation files (the "Font Software"), to reproduce and distribute the
    Font Software, including without limitation the rights to use, copy, merge,
    publish, distribute, and/or sell copies of the Font Software, and to permit
    persons to whom the Font Software is furnished to do so, subject to the
    following conditions:

    The above copyright and trademark notices and this permission notice shall
    be included in all copies of one or more of the Font Software typefaces.

    The Font Software may be modified, altered, or added to, and in particular
    the designs of glyphs or characters in the Fonts may be modified and
    additional glyphs or characters may be added to the Fonts, only if the fonts
    are renamed to names not containing either the words "Bitstream" or the word
    "Vera".

    This License becomes null and void to the extent applicable to Fonts or Font
    Software that has been modified and is distributed under the "Bitstream
    Vera" names.

    The Font Software may be sold as part of a larger software package but no
    copy of one or more of the Font Software typefaces may be sold by itself.

    THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS
    OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT OF COPYRIGHT, PATENT,
    TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL BITSTREAM OR THE GNOME
    FOUNDATION BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, INCLUDING
    ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL DAMAGES,
    WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF
    THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM OTHER DEALINGS IN THE
    FONT SOFTWARE.

    Except as contained in this notice, the names of Gnome, the Gnome
    Foundation, and Bitstream Inc., shall not be used in advertising or
    otherwise to promote the sale, use or other dealings in this Font Software
    without prior written authorization from the Gnome Foundation or Bitstream
    Inc., respectively. For further information, contact: fonts at gnome dot
    org.

    Arev Fonts Copyright
    ------------------------------

    Copyright (c) 2006 by Tavmjong Bah. All Rights Reserved.

    Permission is hereby granted, free of charge, to any person obtaining
    a copy of the fonts accompanying this license ("Fonts") and
    associated documentation files (the "Font Software"), to reproduce
    and distribute the modifications to the Bitstream Vera Font Software,
    including without limitation the rights to use, copy, merge, publish,
    distribute, and/or sell copies of the Font Software, and to permit
    persons to whom the Font Software is furnished to do so, subject to
    the following conditions:

    The above copyright and trademark notices and this permission notice
    shall be included in all copies of one or more of the Font Software
    typefaces.

    The Font Software may be modified, altered, or added to, and in
    particular the designs of glyphs or characters in the Fonts may be
    modified and additional glyphs or characters may be added to the
    Fonts, only if the fonts are renamed to names not containing either
    the words "Tavmjong Bah" or the word "Arev".

    This License becomes null and void to the extent applicable to Fonts
    or Font Software that has been modified and is distributed under the
    "Tavmjong Bah Arev" names.

    The Font Software may be sold as part of a larger software package but
    no copy of one or more of the Font Software typefaces may be sold by
    itself.

    THE FONT SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
    EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO ANY WARRANTIES OF
    MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT
    OF COPYRIGHT, PATENT, TRADEMARK, OR OTHER RIGHT. IN NO EVENT SHALL
    TAVMJONG BAH BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
    INCLUDING ANY GENERAL, SPECIAL, INDIRECT, INCIDENTAL, OR CONSEQUENTIAL
    DAMAGES, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
    FROM, OUT OF THE USE OR INABILITY TO USE THE FONT SOFTWARE OR FROM
    OTHER DEALINGS IN THE FONT SOFTWARE.

    Except as contained in this notice, the name of Tavmjong Bah shall not
    be used in advertising or otherwise to promote the sale, use or other
    dealings in this Font Software without prior written authorization
    from Tavmjong Bah. For further information, contact: tavmjong @ free
    . fr.
