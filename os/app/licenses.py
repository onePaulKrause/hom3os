#!/usr/bin/env python3
"""What build.sh put together, looked at file by file, and the list of every
part in it that others made:

    licenses.py STAGE OUT --musl ... --python ... --app ... --engine ...

It stops the build, and names the file, when there is
- a file under the GNU General Public License or one of its relatives (LGPL,
  AGPL): by its SPDX line, by the notice in its head, by the license's name in a
  program, by the license a Python package names for itself, by a page in a
  package that puts something of it under one of them
- a program linked with GNU readline or gdbm, which are under the GPL
- a program for another processor or another system
- a part whose license text can't be found

One exception, and the list names each case of it: GCC's runtime libraries
(libgcc_s, libstdc++ and the like), which some Python packages bring as files
of their own. They're under the GPL's version 3 with GCC's own exception, and
that lets a program under any license use them.
"""
import argparse
import csv
import email.parser
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
PY = "usr/lib/python3.12"
# the text of the GPL's version 3, for the list: Ubuntu and Debian have it
GPL3 = "/usr/share/common-licenses/GPL-3"

# ---- the stop
PAGE = re.compile(r"(licen[sc]e|copying|notice|copyright|credits|authors|third[-_ ]?part)", re.I)
GAP = rb"[\s#*/;!-]+"
NOTICE = re.compile(rb"GNU" + GAP + rb"(?:(?:Lesser|Affero|Library)" + GAP + rb")?General" + GAP + rb"Public" + GAP + rb"License", re.I)
SPDX = re.compile(rb"SPDX-License-Identifier:[ \t]*([^\r\n]{1,120})")
FREE = re.compile(r"\b(MIT|BSD|0BSD|ISC|Apache|X11|Zlib|CC0|Unlicense|PSF)", re.I)
GCC = re.compile(r"^lib(gcc_s|stdc\+\+|gfortran|gomp|atomic|itm|ssp)(?=[-.])[^/]*\.so(\.[0-9.]+)?$")
QUAD = re.compile(r"^libquadmath(?=[-.])[^/]*\.so(\.[0-9.]+)?$")
MADE_BY = re.compile(rb"GCC: \(([^)\0]{0,80})\) ([0-9][0-9.]*(?: [0-9]{8})?)")
EXCEPTION = re.compile(r"GCC RUNTIME LIBRARY EXCEPTION|WITH GCC-exception-3\.1", re.I)
# a page that gives something out under one of them: its full text, or the
# words that put a file under it. One that only speaks of it does neither
TERMS = re.compile(r"GNU (?:LESSER |AFFERO |LIBRARY )?GENERAL PUBLIC LICENSE\s+Version \d|"
                   r"under the terms of\s+(?:the )?GNU\s+(?:(?:Lesser|Affero|Library)\s+)?General\s+Public\s+License|"
                   r"(?m:^License:\s*(?:GPL|LGPL|AGPL))", re.I)
CHOICE = re.compile(r"choose\s+\*?one\*?\s+of\s+the\s+two\s+licenses", re.I)
LINKED = (b"libreadline.so", b"libhistory.so", b"libgdbm", b"rl_library_version", b"gdbm_open",
          b"command line editing using GNU readline", b"interface to the GNU DBM (GDBM) library")
MODULE = re.compile(r"^(readline|_gdbm)\..*\bso$|^(readline|_gdbm)\.so$")
MACH_O = (b"\xfe\xed\xfa\xce", b"\xfe\xed\xfa\xcf", b"\xce\xfa\xed\xfe", b"\xcf\xfa\xed\xfe", b"\xca\xfe\xba\xbe")
AARCH64 = 183


def stop(why):
    print("== STOP: " + why, file=sys.stderr)
    sys.exit(1)


def text(path):
    with open(path, encoding="utf-8", errors="replace") as f:
        return f.read().strip("\n")


def system_of(b):
    """the system a program is for, when that isn't HOM3OS"""
    if b[:4] == b"\x7fELF":
        kind = int.from_bytes(b[18:20], "little") if len(b) > 20 else AARCH64
        return None if kind in (0, AARCH64) else "a program for another processor (ELF, %d)" % kind
    if b[:2] == b"MZ" and len(b) > 64:
        at = int.from_bytes(b[60:64], "little")
        return "a program for Windows" if b[at:at + 4] == b"PE\0\0" else None
    return "a program for a Mac" if b[:4] in MACH_O and len(b) > 64 else None


def under_gpl(rel, b):
    """why a file counts as one under the GPL or a relative of it, or None"""
    name = os.path.basename(rel)
    if "espeak" in rel.lower():
        return "eSpeak NG is under the GPL"
    if b[:4] == b"\x7fELF":
        if QUAD.match(name):
            return "GCC's libquadmath is under the LGPL, and GCC's exception doesn't cover it"
        if MODULE.match(name) or any(w in b for w in LINKED):
            return "linked with GNU readline or gdbm, which are under the GPL without an exception"
        return "the program names the license" if not GCC.match(name) and NOTICE.search(b) else None
    if PAGE.search(name):
        return None
    if name == "METADATA" and ".dist-info/" in rel:
        # what the package says of its license, in the lines before its own page
        says = [l.split(":", 1)[1].split("::")[-1].strip() for l in b.split(b"\n\n")[0].decode("utf-8", "replace").split("\n")
                if re.match(r"License(-Expression)?:|Classifier: License ::", l)]
        bad = [x for x in says if re.search(r"GPL|General Public License", x) and not (re.search(r"\bOR\b", x) and FREE.search(x))]
        return "the package says of itself: %s" % bad[0][:70] if bad else None
    if b"\0" in b[:4096]:
        return None
    for m in SPDX.finditer(b):
        x = m.group(1).decode("latin-1")
        if "GPL" in x and "GCC-exception" not in x and not (re.search(r"\bOR\b", x, re.I) and FREE.search(x)):
            return "its own line: SPDX-License-Identifier: %s" % x.strip()[:60]
    return "the notice in it names the license" if NOTICE.search(b) else None


def compilers(b):
    """what a library says of the compiler it is from, each one once: (Alpine 14.2.0) 14.2.0"""
    out = []
    for m in MADE_BY.finditer(b):
        x = "(%s) %s" % (m.group(1).decode("latin-1"), m.group(2).decode())
        if x not in out:
            out.append(x)
    return out


def owners(sp):
    """which package a file belongs to, by the packages' own lists (RECORD)"""
    of = {}
    for n in sorted(os.listdir(sp)):
        rec = os.path.join(sp, n, "RECORD")
        if n.endswith(".dist-info"):
            who = tuple(n[:-len(".dist-info")].split("-", 1))
            of[n] = who
            if os.path.isfile(rec):
                with open(rec, encoding="utf-8", errors="replace", newline="") as f:
                    of.update((os.path.normpath(row[0]), who) for row in csv.reader(f) if row)

    def owner(path):
        rel = os.path.relpath(path, sp)
        top = rel.split(os.sep)[0]
        if rel.startswith(".."):
            return None
        # (a file its package's list lacks: by the folder it is in)
        return of.get(rel) or of.get(top) or next((w for w in of.values() if top.endswith(".libs") and re.sub(r"[-_.]+", "-", w[0]).lower() == re.sub(r"[-_.]+", "-", top[:-5]).lower()), None)
    return owner


def look(top):
    """Every file under `top`. What must not be there stops the build; GCC's libraries come back:
    (where, name, compiler, package, version)."""
    sp = os.path.join(top, PY, "site-packages")
    owner, seen, bad, gcc, pages, elfs = owners(sp), 0, [], [], [], []
    for d, ds, fs in os.walk(top):
        ds.sort()
        for f in sorted(fs):
            p = os.path.join(d, f)
            if os.path.islink(p):
                continue
            rel = os.path.relpath(p, top)
            with open(p, "rb") as o:
                b = o.read()
            seen += 1
            why = system_of(b) or under_gpl(rel, b)
            if why:
                bad.append((rel, why))
            elif PAGE.search(f) and p.startswith(sp + os.sep) and not f.endswith((".py", ".pyc")) and b"\0" not in b[:4096]:
                t = b.decode("utf-8", "replace")
                m = TERMS.search(t)
                if m:
                    pages.append((rel, owner(p), "exception" if EXCEPTION.search(t) else "choice" if CHOICE.search(t) else "", " ".join(m.group(0).split())))
            if b[:4] == b"\x7fELF" and p.startswith(sp + os.sep) or GCC.match(f):
                elfs.append((p, owner(p)))
                if GCC.match(f):
                    gcc.append((rel, f, "; ".join(compilers(b))) + (owner(p) or ("", "")))
    for k, x in enumerate(gcc):
        if not x[2]:                    # it names no compiler: those of the parts linked with it do
            by = []
            for p, who in elfs:
                if who == x[3:5] and os.path.basename(p) != x[1]:
                    with open(p, "rb") as o:
                        b = o.read()
                    by += [c for c in compilers(b) if c not in by] if x[1].encode() in b else []
            gcc[k] = x[:2] + ("; ".join(by),) + x[3:]
    bad += [(rel, "the page puts something of %s under it (\"%s\")" % ("the package %s %s" % who if who else "this package", words[:80])) for rel, who, right, words in pages if not right]
    bad += [(x[0], "a library of GCC's that no package lists") for x in gcc if not x[3]]
    if bad:
        for rel, why in bad[:12]:
            print("   %s: %s" % (rel, why), file=sys.stderr)
        stop("%d files must not be in it (above)" % len(bad))
    print("   %d files looked at: none is under the GPL, the LGPL or the AGPL%s, and none is for another system" % (seen, " but GCC's runtime libraries (%d, in the list)" % len(gcc) if gcc else ""))
    return gcc


# ---- the list
def fence(s):
    return "```text\n" + s.replace("```", "'''") + "\n```\n"


def declared(meta):
    """What a package says its license is: its own field, else its classifiers."""
    x = (meta.get("License-Expression") or "").strip()
    if x:
        return x
    c = [v.split("::")[-1].strip() for v in meta.get_all("Classifier") or [] if v.startswith("License ::")]
    c = [v for v in c if v != "OSI Approved"]
    f = (meta.get("License") or "").strip().split("\n")[0]
    return "; ".join(c) or (f if len(f) < 80 else "") or "see its text"


def packages(sp):
    out = []
    for n in sorted(os.listdir(sp), key=str.lower):
        if n.endswith(".dist-info"):
            d = os.path.join(sp, n)
            m = email.parser.Parser().parsestr(text(os.path.join(d, "METADATA")))
            found = [os.path.join(a, f) for a, _, fs in os.walk(d) for f in fs if re.search(r"(licen[sc]e|copying|notice|copyright)", f, re.I) or os.path.basename(a) == "licenses"]
            url = next((u.split(",", 1)[1].strip() for u in m.get_all("Project-URL") or [] if re.search(r"source|repo|home|github", u.split(",")[0], re.I)), None) or m.get("Home-page") or "https://pypi.org/project/" + m["Name"]
            out.append((m["Name"], m["Version"], declared(m), url, sorted(found)))
    return out


def pins():
    out = {}
    for l in open(os.path.join(HERE, "pins.txt"), encoding="utf-8"):
        if l.strip() and not l.startswith("#"):
            name, version, _, url = l.split()
            out[name] = (version, re.sub(r"/(releases/download|archive)/.*$", "", url))
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("stage")
    p.add_argument("out")
    for k in ("musl", "openssl", "zlib", "libffi", "sqlite", "python", "app", "engine"):
        p.add_argument("--" + k, required=True)
    a = p.parse_args()
    gcc = look(a.stage)
    V = pins()
    fonts = os.path.join(a.stage, "usr/share/fonts/hom3")
    J = os.path.join
    # name, what it does here, version, license, where from, its text
    parts = [
        ("musl", "the C library", V["musl"][0], "MIT", "https://musl.libc.org", J(a.musl, "COPYRIGHT")),
        ("Python", "runs the app", V["python"][0], "PSF-2.0", V["python"][1], J(a.python, "LICENSE")),
        ("What Python is made with", "Expat, libmpdec, the Mersenne Twister and other parts, compiled into Python", "with Python", "MIT, BSD and others like them", "https://docs.python.org/3/license.html", J(a.python, "Doc/license.rst")),
        ("OpenSSL", "inside Python", V["openssl"][0], "Apache-2.0", V["openssl"][1], J(a.openssl, "LICENSE")),
        ("zlib", "inside Python", V["zlib"][0], "Zlib", V["zlib"][1], J(a.zlib, "LICENSE")),
        ("libffi", "inside Python", V["libffi"][0], "MIT", V["libffi"][1], J(a.libffi, "LICENSE")),
        ("SQLite", "inside Python", V["sqlite"][0], "public domain", V["sqlite"][1], J(a.sqlite, "LICENSE")),
        ("DejaVu", "fonts", "2.37", "Bitstream Vera and Arev terms", "https://dejavu-fonts.github.io", J(fonts, "DejaVu-LICENSE.txt")),
        ("Noto Color Emoji", "a font", "", "OFL-1.1", "https://github.com/googlefonts/noto-emoji", J(fonts, "LICENSE-NotoColorEmoji.txt")),
        ("Space Grotesk", "a font", V["spacegrotesk"][0], "OFL-1.1", V["spacegrotesk"][1], J(fonts, "LICENSE-SpaceGrotesk.txt")),
        ("JetBrains Mono", "a font", V["jetbrainsmono"][0], "OFL-1.1", V["jetbrainsmono"][1], J(fonts, "LICENSE-JetBrainsMono.txt")),
    ]
    app = sorted(n for n in os.listdir(a.app) if os.path.isfile(J(a.app, n)))
    terms = [J(a.app, n) for n in app if re.match(r"(licen[sc]e|eula)", n, re.I)]
    named = [J(a.app, n) for n in app if re.search(r"third[-_ ]?part|notice|credits", n, re.I)]
    both = [("The GNU General Public License, version 3", GPL3), ("The GCC Runtime Library Exception, version 3.1", J(HERE, "gcc-exception.txt"))]
    lost = [q[0] for q in parts if not os.path.isfile(q[5])] + [n for n, f in both if gcc and not os.path.isfile(f)] + ([] if terms else ["the HOM3 app"]) + ([] if os.path.isfile(J(a.engine, "NOTICE")) else ["the engine's parts"])
    if lost:
        stop("no license text found for: " + ", ".join(lost))
    brought = packages(J(a.stage, PY, "site-packages"))
    out = ["# Parts made by others", "",
           "What is in `store.bin`, the program store with the HOM3 app, as `app/build.sh` made it. HOM3's engine is under",
           "`LICENSE.txt` of its repository, the HOM3 app under its own license, given below. The other parts aren't HOM3's.",
           "Each keeps its own license, and the texts follow the tables.", "",
           "| Part | What it does here | Version | License | Where from |", "|---|---|---|---|---|"]
    out += ["| %s | %s | %s | %s | %s |" % (n, w, v or "named in its text", l, u) for n, w, v, l, u, _ in parts]
    out += ["| What the engine is made with | QuickJS, Rust's library, Mozilla's root certificates and more | listed in its own notice, below | | |", "",
            "## Python packages the app uses", "", "| Package | Version | License | Where from |", "|---|---|---|---|"]
    out += ["| %s | %s | %s | %s |" % (n, v, l.replace("|", "/"), u) for n, v, l, u, _ in brought]
    if gcc:
        what = {"libgcc_s": "GCC's support routines", "libstdc++": "GCC's C++ library", "libgfortran": "GCC's Fortran library", "libgomp": "GCC's OpenMP library", "libatomic": "GCC's atomic operations", "libitm": "GCC's transactional memory library", "libssp": "GCC's stack protector"}
        out += ["", "## GCC's runtime libraries", "",
                "Some of those packages bring libraries of the compiler they were built with. Each is a file of its own, as the",
                "package's makers publish it, unchanged. None is part of HOM3OS or of the HOM3 app. They're under version 3 of the",
                "GNU General Public License with the GCC Runtime Library Exception, version 3.1, which lets a program under any",
                "license use them. Both texts are below.", "",
                "| File | What it is | Version | Brought by |", "|---|---|---|---|"]
        out += ["| `/%s` | %s | GCC %s | %s %s |" % (rel, what.get(re.match(r"lib[a-z_+]+", f).group(0), "a library of GCC's"), re.sub(r"\(GNU\) ", "", by) or "that its maker doesn't name", n, v) for rel, f, by, n, v in gcc]
        out += ["", "If you give the store to somebody else, the GPL asks you to give or offer them the source of these libraries too: the",
                "versions in the table, from https://gcc.gnu.org, with the changes of whoever built them. Give them this list as well."]
    out += ["", "## License texts", ""]
    given = {}
    for n, _, _, l, _, f in parts:
        body = text(f)
        out += ["### %s (%s)" % (n, l), "", "The same text as %s's, above.\n" % given[body] if body in given else fence(body)]
        given.setdefault(body, n)
    out += ["### The engine's parts", "", fence(text(J(a.engine, "NOTICE")))]
    for f in terms:
        out += ["### The HOM3 app (its %s)" % os.path.basename(f), "", fence(text(f))]
    for f in named:
        out += ["### The app's parts (its %s)" % os.path.basename(f), "",
                "This is the list of the app's whole release, and more than the store has: the voice programs, their voices and the",
                "packages for other computers aren't in it. The Python packages that are in it stand in the table above.", "", fence(text(f))]
    for n, v, l, _, fs in brought:
        out += ["### %s %s (%s)" % (n, v, l), ""] + ([fence(text(f)) for f in fs] or ["Its package carries no license file; the license above is its author's own statement in it.", ""])
    for n, f in both if gcc else []:
        out += ["### %s" % n, "", fence(text(f))]
    with open(a.out, "x", encoding="utf-8") as f:
        f.write("\n".join(out) + "\n")
    print("   %d parts and %d Python packages listed, each with its license" % (len(parts), len(brought)))
    return 0


if __name__ == "__main__":
    sys.exit(main())
