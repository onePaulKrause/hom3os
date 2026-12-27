# Working on HOM3OS

| You want to | Do this |
|---|---|
| Tell us how it ran on your board | Write to contact@hom3.org: board, memory size, screen, image name, what failed. We don't publish boot reports. |
| Report something that breaks | Open a "Something breaks" issue |
| Report a security problem | Privately. [SECURITY.md](SECURITY.md) says how |
| Bring up a board | [PORTING.md](PORTING.md), then a "Port a board" issue |
| Write a driver | See "Drivers we need" in [BOARDS.md](BOARDS.md), and open an issue before you start |
| Work on HOM3 Linux | [linux/README.md](linux/README.md) |
| Work without a board | HOM3OS runs in a window on a PC: [os/README.md](os/README.md#without-a-board). So does the page engine: [engine/README.md](engine/README.md) |
| Take it your own way | Fork it. The rules are below |
| Use it in a company, or sell hardware with it | You need a license from HOM3: contact@hom3.org |

## Forks

Fork it, port it, share it. Four rules:

1. **Your own name.** HOM3, HOM3OS and the logo stay with HOM3. "Based on HOM3OS" is fine. Don't call
   a build of yours official.
2. **Keep [LICENSE.txt](LICENSE.txt)** and every line that starts with "Required Notice" in any copy
   you share.
3. **Personal and noncommercial.** Selling it, or hardware with it, needs a license from HOM3.
4. **Parts made by others** keep their own licenses, so keep their notices too.

Tell us about your fork. If it runs on a board, we'll link to its source from [BOARDS.md](BOARDS.md),
as your work and not ours. If something in it looks wrong, the link goes.

## Sending a change

1. One change per pull request: one board, one driver or one fix.
2. Say what you ran it on: board, memory size, screen. A PC-only change to the engine says which
   checks you ran.
3. Source only. No compiled files, images, archives or long blocks of encoded data, because nobody can
   review those.
4. If a script fetches something, it names the address, the version and the SHA-256. Say in the pull
   request why it's needed.
5. No code pasted from Linux, U-Boot or a vendor's kit. PORTING.md has the rule and its one
   exception.
6. If an AI wrote part of it, say which part.
7. Sign off each commit with `git commit -s`.

HOM3 reviews every change before it goes in. What we can't follow stays out, however well it works.
HOM3 builds its images itself. If a change turns out to be harmful, we take it out, say so here, and
report the account to GitHub.

## What signing off means

With that line you say three things:

1. You wrote the change, or have the right to send it, as the
   [Developer Certificate of Origin](https://developercertificate.org/) puts it.
2. HOM3 may use the change, alter it and license it together with the rest of HOM3OS, under this
   license and under paid ones.
3. Nothing in it is hidden. It does what your pull request says, and nothing else.

You keep the copyright, and you can use your own work anywhere else. The second point is there
because HOM3 licenses HOM3OS to companies and needs the same rights to every part of it. If that
doesn't suit you, keep the port in your fork. We'll link to it all the same.
