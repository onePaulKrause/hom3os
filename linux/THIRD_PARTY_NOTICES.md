# Parts made by others: linux

The files here are published under [LICENSE.txt](../LICENSE.txt), but for the one below.

## In this folder

| Where | What it is | License | From |
|---|---|---|---|
| `boards/forlinx-ok3588-c/rk3588-hom3-ok3588c.dts` | What is wired to what on that board, as a device tree | GPL-2.0-or-later or MIT. HOM3 uses it under MIT, below | Written by HOM3 from mainline Linux's `rk3588-fet3588-c.dtsi` and `rk3588-ok3588-c.dts` by Dmitry Yashin, which have the same license |

There are no patches to Linux in this folder, and no program of Armbian's or Ubuntu's.

## Fetched when you build

| Part | What it does | Version | License | From |
|---|---|---|---|---|
| Armbian's Linux kernel for Rockchip chips | `kernel/build.sh` builds the window's kernel from it, and the device tree above takes the chip's part from it | Commit `372ce582b94a3360a29727c3c49c88bb7509da22`, branch `rk-6.1-rkr5.1` | GPL-2.0 | <https://github.com/armbian/linux-rockchip> |

If you give somebody the kernel you built, you owe them its source: that commit, `kernel/window.config` and the
configuration you started from.

## What HOM3 Linux itself is made of

[Armbian](https://www.armbian.com) and, under it, [Ubuntu](https://ubuntu.com). Their packages keep their own
licenses, which stand in `/usr/share/doc` on the system. Armbian and Ubuntu are names of their owners, who have
no part in HOM3 Linux. No image with HOM3 Linux on it has been published yet.

## License texts

### MIT, for the device tree

    Permission is hereby granted, free of charge, to any person obtaining
    a copy of this software and associated documentation files (the
    "Software"), to deal in the Software without restriction, including
    without limitation the rights to use, copy, modify, merge, publish,
    distribute, sublicense, and/or sell copies of the Software, and to
    permit persons to whom the Software is furnished to do so, subject to
    the following conditions:

    The above copyright notice and this permission notice shall be included
    in all copies or substantial portions of the Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
    AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
    OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
    THE SOFTWARE.
