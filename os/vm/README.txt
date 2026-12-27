HOM3OS in a window
==================

This is HOM3OS alpha 1 as a virtual machine. You can try it on a PC or a Mac:
no board, no memory card, and nothing on your computer changes.
@app The HOM3 app is on it.
@alone It is HOM3OS alone, without the HOM3 app.

You need 8 GB of memory and QEMU 6.2 or newer, a free program that plays a
second computer inside yours. HOM3OS is made for ARM chips. On a PC, QEMU plays
the chip too, so everything is slower than on a board.


Windows 10 and 11
-----------------
1. Unpack the zip: right-click it and choose "Extract All".
2. Get QEMU. Open "Terminal" or "Command Prompt" from the Start menu, type
   this line and press Enter:

       winget install SoftwareFreedomConservancy.QEMU

   Or take its installer from https://www.qemu.org/download/#windows
3. Open the new folder and double-click start-windows.cmd. If Windows asks
   about an unknown publisher, choose "Run". If it won't start it at all:
   right-click an empty spot in that folder, choose "Open in Terminal", type
   .\start-windows.cmd and press Enter.


Mac
---
1. Double-click the zip. The folder hom3os-vm appears beside it.
2. Get QEMU. Open Terminal and type this line (brew is Homebrew, and
   https://brew.sh says how to get it):

       brew install qemu

3. In Terminal, type the word bash and a space, drag start-mac.command from
   the folder into the window, and press Enter.

We haven't started it on a Mac ourselves yet. If the window stays black, do
step 3 again with a space and the word slow at the end, and tell us.


Linux
-----
1. Unpack the zip.
2. Get QEMU. On Ubuntu, Debian and Mint:

       sudo apt install qemu-system-arm qemu-system-gui

3. Open a terminal in the folder and type:

       bash start-linux.sh


What you see
------------
- The HOM3 mark, then "Welcome to HOM3". Choose a PIN of six digits, and
  enter it a second time.
@app - The app comes next. On a PC that takes a minute or so. Then it fills the
@app   window, and its setup asks for a PIN of its own.
@app - A click on the short bar at the top edge shows HOM3OS's own tabs. TERM is
@app   its terminal, SYS has its settings. HOM3 goes back to the app.
@alone - HOM3OS's terminal, TERM. Type help. The other tabs are HOM3OS's own screens,
@alone   and SYS has its settings.
- To end it: SYS, then two clicks on "Shut down". That saves first. Closing
  the window is like pulling the plug.

Your PIN and your files are in hom3os-disk.qcow2. To begin again from the
start, unpack the zip into a new folder.


What this can't show you
------------------------
There is no network, no sound, no USB stick and no HOM3 Linux in the virtual
machine, and its speed says nothing about a board's. This is an early
version: don't keep anything in it that you can't afford to lose or to have
seen. KNOWN_ISSUES.md has the whole list.

Something doesn't work? hom3os-log.txt in the folder has what HOM3OS said at
its last start. Look through it, then send it to contact@hom3.org with a line
about what you saw.

LICENSE.txt has the terms. THIRD_PARTY_NOTICES.md lists the parts made by
others.
