#!/usr/bin/env python3
"""Puts the parts build.sh has fetched and compiled into one folder, laid out
as the programs on HOM3OS see it:

    assemble.py packages LIST FOLDER    are the packages of LIST (packages.txt)
                                        in FOLDER, and nothing else? The exit
                                        code says so
    assemble.py stage STAGE ...         STAGE is Python as its own `make
                                        install` leaves it. The rest goes in:

    lib/ld-musl-aarch64.so.1        musl, which starts every other program
    usr/bin, usr/lib/python3.12     Python, with the packages
    app/                            the app, with hom3os_ui.py (the screens
                                    HOM3OS draws itself), the engine's
                                    hom3os_screens.py, and hom3os_shell.py,
                                    which joins them to the app
    usr/lib/hom3os/                 the engine
    usr/share/fonts/hom3/           fonts
    usr/share/doc/hom3nfe/          the engine's list of its own parts
    etc/                            what programs look for there, and:
    etc/hom3os/app                  the command HOM3OS starts the app with
    etc/hom3/caps.json              what machine this is (the app asks). HOM3OS
                                    takes the panel out of its copy when none is
                                    plugged in

What only a build needs goes (headers, Python's build folder), and so do the
packages' own tests. Python's code is compiled ahead: HOM3OS's program store is
read only, so it could keep nothing it compiled itself.
"""
import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
from licenses import system_of  # noqa: E402

PY = "usr/lib/python3.12"
FACES = {"SpaceGrotesk-Regular.ttf", "SpaceGrotesk-Bold.ttf", "JetBrainsMono-Regular.ttf"}


def stop(why):
    print("== STOP: " + why, file=sys.stderr)
    sys.exit(1)


def sha(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 20), b""):
            h.update(b)
    return h.hexdigest()


def write(path, text):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        f.write(text)


def copy(src, dst):
    os.makedirs(os.path.dirname(dst), exist_ok=True)
    shutil.copyfile(src, dst)


def files(top):
    for d, _, fs in os.walk(top):
        for f in fs:
            p = os.path.join(d, f)
            if not os.path.islink(p):
                yield p


def packages(listed, folder):
    want = set(re.findall(r"--hash=sha256:([0-9a-f]{64})", open(listed, encoding="utf-8").read()))
    have = [sha(os.path.join(folder, n)) for n in os.listdir(folder)]
    return 0 if len(have) == len(want) and set(have) == want else 1


def unpack(wheel, sp):
    """A package as its makers publish it, into site-packages. What it would put
    elsewhere is commands to type and headers: nothing on HOM3OS asks for them. A
    program for another system in it (some bring one for each) stays out: how many
    there were."""
    foreign = 0
    with zipfile.ZipFile(wheel) as z:
        for i in z.infolist():
            name = re.sub(r"^[^/]+\.data/(purelib|platlib)/", "", i.filename)
            if i.is_dir() or re.match(r"^[^/]+\.data/", name):
                continue
            if name.startswith("/") or ".." in name.split("/"):
                stop("%s wants to write to %s" % (os.path.basename(wheel), i.filename))
            to = os.path.join(sp, name)
            if os.path.exists(to):
                stop("two packages bring %s" % name)
            b = z.read(i)
            if system_of(b):
                foreign += 1
                continue
            os.makedirs(os.path.dirname(to), exist_ok=True)
            with open(to, "wb") as o:
                o.write(b)
    return foreign


def sgp4(repo, sp):
    """Satellite positions. Its maker publishes no build for musl on ARM, and ships the
    same calculations in plain Python for a computer without one: that half is used."""
    version = re.search(r"""__version__\s*=\s*['"]([\d.]+)['"]""", open(os.path.join(repo, "sgp4/__init__.py"), encoding="utf-8").read()).group(1)
    for p in files(os.path.join(repo, "sgp4")):
        rel = os.path.relpath(p, repo)
        if rel.endswith(".py") and not re.search(r"(^|/)test", rel):
            copy(p, os.path.join(sp, rel))
    info = os.path.join(sp, "sgp4-%s.dist-info" % version)
    write(os.path.join(info, "METADATA"), "Metadata-Version: 2.1\nName: sgp4\nVersion: %s\nLicense: MIT\nHome-page: https://github.com/brandon-rhodes/python-sgp4\n" % version)
    copy(os.path.join(repo, "LICENSE"), os.path.join(info, "LICENSE"))


def tests_out(sp):
    """The packages' own tests go: folders of that name, and test_*.py beside a package's
    code. One that other code asks for stays."""
    found, code = [], []
    for d, ds, fs in os.walk(sp):
        for x in [x for x in ds if x in ("tests", "test", "SelfTest")]:
            found.append(os.path.join(d, x))
            ds.remove(x)
        for f in fs:
            if f.endswith(".py"):
                (found if d != sp and re.match(r"test_.*\.py$", f) else code).append(os.path.join(d, f))
    said = {p: open(p, encoding="utf-8", errors="ignore").read() for p in code}
    for p in found:
        up, name = os.path.dirname(p), re.sub(r"\.py$", "", os.path.basename(p))
        dotted = re.escape(os.path.relpath(up, sp).replace(os.sep, ".") + "." + name)
        asked = re.compile(r"(?m)^\s*(?:from|import)\s+%s\b" % dotted)
        near = re.compile(r"(?m)^\s*from\s+\.\s*(?:%s\b|import\s[^\n]*\b%s\b)" % (name, name))
        if any(asked.search(s) or os.path.dirname(q) == up and near.search(s) for q, s in said.items()):
            continue
        shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)


def the_app(repo, to):
    """The app, as its repository has it. A package beside it is in site-packages already."""
    for p in files(repo):
        rel = os.path.relpath(p, repo)
        if rel.split(os.sep)[0] not in (".git", "vendored-wheels"):
            copy(p, os.path.join(to, rel))


def fonts(own, faces, to):
    for n in os.listdir(own):
        if n.endswith((".ttf", ".txt")):
            copy(os.path.join(own, n), os.path.join(to, n))
    left = set(FACES)
    for z in faces:
        with zipfile.ZipFile(z) as f:
            names = [n for n in f.namelist() if not n.startswith("__MACOSX/")]
            for n in names:
                base = os.path.basename(n)
                if base in left:
                    left.remove(base)
                    with open(os.path.join(to, base), "wb") as o:
                        o.write(f.read(n))
            page = [n for n in names if os.path.basename(n) == "OFL.txt"]
            if len(page) != 1:
                stop("%s has no license page" % os.path.basename(z))
            with open(os.path.join(to, "LICENSE-%s.txt" % os.path.basename(z).split("-")[0]), "wb") as o:
                o.write(f.read(page[0]))
    if left:
        stop("not in the fonts' archives: " + ", ".join(sorted(left)))


def hide(stage, folder):
    """The folder it was built in is named nowhere in the result. In a program every byte
    keeps its place: there the new name is filled up with slashes, which mean nothing."""
    old = folder.rstrip("/").encode()
    new = b"/build"
    for p in list(files(stage)):
        b = open(p, "rb").read()
        if old not in b:
            continue
        binary = b"\0" in b[:4096]
        if binary and len(old) < len(new):
            stop("%s names this folder, and its name is too short to be replaced" % os.path.relpath(p, stage))
        with open(p, "r+b") as o:
            o.write(b.replace(old, new.ljust(len(old), b"/") if binary else new))
            o.truncate()


def stage(a):
    s, lib = a.stage, os.path.join(a.stage, PY)
    sp = os.path.join(lib, "site-packages")
    # Python, without what only a build needs
    for d in ["usr/include", "usr/share", "usr/lib/pkgconfig", PY + "/ensurepip/_bundled", PY + "/idlelib", PY + "/tkinter", PY + "/turtledemo"] \
            + [PY + "/" + n for n in os.listdir(lib) if n.startswith("config-")]:
        shutil.rmtree(os.path.join(s, d), ignore_errors=True)
    for p in list(files(s)):
        if p.endswith((".pyc", ".a")):
            os.remove(p)
    for n in os.listdir(os.path.join(s, "usr/bin")):
        if n not in ("python3", "python3.12"):
            os.remove(os.path.join(s, "usr/bin", n))
    copy(os.path.join(a.musl, "lib/libc.so"), os.path.join(s, "lib/ld-musl-aarch64.so.1"))
    os.chmod(os.path.join(s, "lib/ld-musl-aarch64.so.1"), 0o755)
    subprocess.run([a.strip, os.path.join(s, "usr/bin/python3.12")] + sorted(p for p in files(os.path.join(lib, "lib-dynload")) if p.endswith(".so")), check=True)

    # the packages
    foreign = [(w.split("-")[0], unpack(os.path.join(a.packages, w), sp)) for w in sorted(os.listdir(a.packages))]
    if any(n for _, n in foreign):
        print("   programs for other systems left out of the packages: %s" % ", ".join("%d of %s's" % (n, w) for w, n in foreign if n))
    sgp4(a.sgp4, sp)
    tests_out(sp)

    # the app, and what joins it to HOM3OS
    the_app(a.app, os.path.join(s, "app"))
    copy(os.path.join(HERE, "hom3os_ui.py"), os.path.join(s, "app/hom3os_ui.py"))
    copy(os.path.join(a.engine, "hom3os_screens.py"), os.path.join(s, "app/hom3os_screens.py"))
    write(os.path.join(s, "app/hom3os_shell.py"), '"""The HOM3 app as it runs everywhere, with the screens HOM3OS draws itself at /ui/*."""\n'
          "from app.main import app\nimport hom3os_ui\nhom3os_ui.mount(app)\n")
    write(os.path.join(s, "etc/hom3os/app"), "cd:/app /usr/bin/python3 -m uvicorn hom3os_shell:app --host 127.0.0.1 --port 8000\n")
    copy(os.path.join(a.engine, "libhom3nfe.so"), os.path.join(s, "usr/lib/hom3os/libhom3nfe.so"))
    for n in ("NOTICE", "NOTICE-rust-library.html"):
        if os.path.isfile(os.path.join(a.engine, n)):
            copy(os.path.join(a.engine, n), os.path.join(s, "usr/share/doc/hom3nfe", n))
    os.makedirs(os.path.join(s, "usr/share/fonts/hom3"))
    fonts(a.fonts, a.faces, os.path.join(s, "usr/share/fonts/hom3"))

    # what programs look for in /etc, and the folders they expect
    write(os.path.join(s, "etc/hosts"), "127.0.0.1 localhost\n::1 localhost\n")
    write(os.path.join(s, "etc/passwd"), "root:x:0:0:root:/home/hom3:/bin/sh\nhom3:x:0:0:hom3:/home/hom3:/bin/sh\n")
    write(os.path.join(s, "etc/group"), "root:x:0:\nhom3:x:0:\n")
    write(os.path.join(s, "etc/resolv.conf"), "")
    write(os.path.join(s, "etc/hostname"), "HOM3OS\n")
    write(os.path.join(s, "etc/hom3/caps.json"), '{"deck": true, "touch": true, "physkbd": false, "os": "HOM3OS", "board": "Orange Pi 5 Plus", '
          '"panel": {"w": 800, "h": 1280, "mm": [107.64, 172.22]}}\n')
    for d in ("dev", "tmp", "run", "home/hom3", "var/log"):
        os.makedirs(os.path.join(s, d), exist_ok=True)

    hide(s, a.hide)
    # (the paths in the compiled files are HOM3OS's, none asks for its source's
    # age, and in one process, with one seed for Python's sets, the same code
    # gives the same file)
    r = subprocess.run([a.python, "-m", "compileall", "-q", "-j", "1", "--invalidation-mode", "unchecked-hash", "-s", s, "-p", "/", lib, os.path.join(s, "app")],
                       capture_output=True, text=True, env=dict(os.environ, PYTHONHASHSEED="0"))
    n = sum(1 for p in files(s) if p.endswith(".pyc"))
    if n < 1000:
        stop("Python's code did not compile (%d files did): %s" % (n, (r.stdout + r.stderr)[-600:]))
    for d, ds, fs in os.walk(s):
        for x in ds:
            os.chmod(os.path.join(d, x), 0o755)
    print("   %d files, %d MB, %d of them Python's code compiled ahead" % (sum(1 for _ in files(s)), sum(os.path.getsize(p) for p in files(s)) // 1000000, n))


def main():
    if sys.argv[1:2] == ["packages"] and len(sys.argv) == 4:
        return packages(*sys.argv[2:])
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("what", choices=["stage"])
    p.add_argument("stage")
    for k in ("musl", "packages", "sgp4", "app", "engine", "fonts", "python", "strip", "hide"):
        p.add_argument("--" + k, required=True)
    p.add_argument("--faces", nargs="+", required=True)
    stage(p.parse_args())
    return 0


if __name__ == "__main__":
    sys.exit(main())
