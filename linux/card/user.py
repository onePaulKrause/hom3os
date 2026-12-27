#!/usr/bin/env python3
"""The user of HOM3 Linux, made while its file system is mounted on a PC.
card/root.sh runs this:

    user.py ROOT < three lines: the name, the password's hash, a time zone

Armbian asks for all this at its first start, on a text screen, and until then
root's password is 1234 on every Armbian, over SSH too. Here it's settled before
the card is written: the first start shows the login screen, and nobody else can
log in. What useradd, passwd and Armbian's own first login
(/usr/lib/armbian/armbian-firstlogin) would do is done to the files:

  - the user, in the groups that Armbian gives one, but for `disk` and `docker`,
    which hand over the whole card without a password, and `tty`, which lets a
    program write into every terminal
  - root has no password. `sudo` does what root's was for
  - no console logs root in by itself any more
  - SSH stays on, as Armbian has it, for the user and not for root's password
  - the login screen starts from the first start on, and the lines that greet a
    text login are on, as Armbian's first login does it
  - the machine has no number yet: the board makes its own (machine-id(5))
"""
import os
import re
import shutil
import sys
import time

R = sys.argv[1].rstrip("/")
GROUPS = ("sudo", "netdev", "audio", "video", "users", "games", "dialout", "plugdev", "input", "bluetooth", "systemd-journal", "ssh", "render")


def stop(why):
    sys.exit("== STOP: " + why)


def lines(path):
    with open(R + path, encoding="utf-8", errors="surrogateescape") as f:
        return f.read().splitlines()


def write(path, out):
    """A file replaced in one step, with the owner and the mode it had."""
    p, new = R + path, R + path + ".hom3-new"
    st = os.stat(p)
    with open(new, "w", encoding="utf-8", errors="surrogateescape") as f:
        f.write("\n".join(out) + "\n")
    os.chown(new, st.st_uid, st.st_gid)
    os.chmod(new, st.st_mode & 0o7777)
    os.replace(new, p)


def drop(path):
    if os.path.lexists(R + path):
        os.remove(R + path)
        return True
    return False


if not R or not os.path.isfile(R + "/etc/armbian-release"):
    stop("that isn't Armbian's root file system")
name, password, zone = (sys.stdin.read().split("\n") + ["", "", ""])[:3]
if not re.fullmatch(r"[a-z][a-z0-9_-]{0,30}", name):
    stop("no user name came in")
if not re.fullmatch(r"\$(?:6|y)\$[./A-Za-z0-9$=]{20,200}", password):
    stop("no password's hash came in")

# ---- the user
passwd, group = lines("/etc/passwd"), lines("/etc/group")
taken = [ln.split(":") for ln in passwd if ln.count(":") >= 6]
for f in taken:
    if 1000 <= int(f[2]) < 60000:
        stop("this Armbian has a user already: %s. The card needs an image as it was downloaded" % f[0])
    if f[0] == name:
        stop("the name %s belongs to a part of Linux itself. Take another one" % name)
names = {ln.split(":")[0] for ln in group}
if name in names:
    stop("the name %s belongs to a part of Linux itself. Take another one" % name)
ids = {int(ln.split(":")[2]) for ln in group if ln.count(":") >= 3}
uid = gid = next(n for n in range(1000, 60000) if n not in ids)
home = "/home/" + name
passwd.append("%s:x:%d:%d:%s:%s:/bin/bash" % (name, uid, gid, name.capitalize(), home))
mine = [g for g in GROUPS if g in names]
if "sudo" not in mine:
    stop("this Armbian has no group sudo: nobody could change anything in it")


def join(all_, at):
    """`name` as a member of its groups, in a file with a line for each group."""
    out = []
    for ln in all_:
        f = ln.split(":")
        if f[0] in mine and len(f) > at:
            f[at] = ",".join([m for m in f[at].split(",") if m] + [name])
        out.append(":".join(f))
    return out


shadow = lines("/etc/shadow")
today = int(time.time() // 86400)
shadow = ["root:!:%d:0:99999:7:::" % today if ln.startswith("root:") else ln for ln in shadow]
shadow.append("%s:%s:%d:0:99999:7:::" % (name, password, today))
write("/etc/group", join(group, 3) + ["%s:x:%d:" % (name, gid)])
if os.path.exists(R + "/etc/gshadow"):
    write("/etc/gshadow", join(lines("/etc/gshadow"), 3) + ["%s:!::" % name])
write("/etc/shadow", shadow)
write("/etc/passwd", passwd)
for f in ("/etc/subuid", "/etc/subgid"):
    if os.path.exists(R + f):
        have = [ln for ln in lines(f) if ln]
        ends = [int(ln.split(":")[1]) + int(ln.split(":")[2]) for ln in have if re.fullmatch(r"[^:]+:\d+:\d+", ln)]
        write(f, have + ["%s:%d:65536" % (name, max([100000] + ends))])
if os.path.lexists(R + home):
    stop("%s is there already" % home)
shutil.copytree(R + "/etc/skel", R + home, symlinks=True)
for folder, dirs, files in os.walk(R + home):
    for n in ["."] + dirs + files:
        os.lchown(os.path.join(folder, n), uid, gid)
os.chmod(R + home, 0o750)
print("   user: %s, in the groups %s" % (name, " ".join(mine)))

# ---- root
sshd = "/etc/ssh/sshd_config"
if os.path.isfile(R + sshd):
    write(sshd, [re.sub(r"^\s*#?\s*PermitRootLogin\s.*", "PermitRootLogin prohibit-password", ln) for ln in lines(sshd)])
quiet = 0
units = R + "/etc/systemd/system"
for d in sorted(os.listdir(units)) if os.path.isdir(units) else []:
    if not (d.endswith(".service.d") and "getty@" in d):
        continue
    for f in sorted(os.listdir(os.path.join(units, d))):
        p = os.path.join(units, d, f)
        if os.path.isfile(p) and "autologin" in open(p, errors="replace").read():
            os.remove(p)
            quiet += 1
print("   root: no password, and no console logs it in by itself (%d of Armbian's settings for that are out)" % quiet)

# ---- the first login is done
if not drop("/root/.not_logged_in_yet"):
    stop("this Armbian had its first login already. The card needs an image as it was downloaded")
drop("/root/.desktop_autologin")

# ---- the login screen
try:
    manager = os.path.basename(lines("/etc/X11/default-display-manager")[0].strip())
except (OSError, IndexError):
    manager = ""
where = next((d + u for u in ({"gdm3": ("gdm3.service", "gdm.service")}.get(manager, (manager + ".service",)) if manager else ())
              for d in ("/usr/lib/systemd/system/", "/lib/systemd/system/") if os.path.lexists(R + d + u)), None)
if where:
    drop("/etc/systemd/system/display-manager.service")
    os.symlink(where, units + "/display-manager.service")
    target = units + "/default.target"
    if os.path.islink(target) and os.path.basename(os.readlink(target)) != "graphical.target":
        os.remove(target)                    # without it, Linux starts into its screens
    print("   login screen: %s, from the first start" % manager)
else:
    print("   login screen: this Armbian has no desktop. HOM3 Linux starts with a text login")

# ---- the lines of a text login, and the machine's number
greet = R + "/etc/update-motd.d"
for n in os.listdir(greet) if os.path.isdir(greet) else []:
    p = os.path.join(greet, n)
    if os.path.isfile(p) and not os.path.islink(p):
        os.chmod(p, os.stat(p).st_mode & 0o777 | 0o111)
if os.path.isfile(R + "/etc/machine-id") and not os.path.islink(R + "/etc/machine-id"):
    open(R + "/etc/machine-id", "w").close()

# ---- the time zone of the computer that makes the card
if re.fullmatch(r"[A-Za-z0-9_+-]+(/[A-Za-z0-9_+-]+)*", zone) and os.path.isfile(R + "/usr/share/zoneinfo/" + zone):
    drop("/etc/localtime")
    os.symlink("../usr/share/zoneinfo/" + zone, R + "/etc/localtime")
    if os.path.exists(R + "/etc/timezone"):
        write("/etc/timezone", [zone])
    print("   time zone: %s, as on this computer" % zone)
