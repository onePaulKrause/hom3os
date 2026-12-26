#!/usr/bin/env python3
"""The engine's root certificates: hold the list to Mozilla's, or make it new. Nothing here goes on
the internet.
    python3 tools/roots.py                       check client/assets/roots.pem (tools/audit.py does)
    python3 tools/roots.py check FILE            check any other list, such as a device's roots.pem
    python3 tools/roots.py make ROOTS.pem LIST   write both files new, on a Debian or Ubuntu PC
Two files have to agree. client/assets/roots.pem is what the engine trusts, each certificate with its
name and SHA-256 above it. tools/mozilla-roots.txt is Mozilla's list as somebody else packed it, names
and SHA-256 only. A certificate that is not on that second list stops the build. A PC's own store
(/etc/ssl) must never be the source: a company's or a network filter's roots sit in it beside Mozilla's.
So `make` reads the files of Debian's ca-certificates package, lets dpkg check them against the
package's own sums, and refuses any that the certifi package does not have too."""
import base64, gzip, hashlib, os, re, subprocess, sys, textwrap, time, unicodedata

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OURS = os.path.join(ROOT, "client", "assets", "roots.pem")
LIST = os.path.join(ROOT, "tools", "mozilla-roots.txt")
PACKAGE = "/usr/share/ca-certificates/"
# roots whose issuers' keys were found compromised in October 2026: never, whatever a list says
WITHDRAWN = {
    "86a1ecba089c4a8d3bbe2734c612ba341d813e043cf9e8a862cd5c57a36bbe6b": "emSign ECC Root CA - G3",
    "d7a7a0fb5d7e2731d771e9484ebcdef71d5f0c3e0a2948782bc83ee0ea699ef4": "AAA Certificate Services",
}


def certs(pem):
    """The certificates of a PEM text, as DER."""
    return [base64.b64decode(b) for b in re.findall(r"-----BEGIN CERTIFICATE-----\s(.*?)-----END CERTIFICATE-----", pem, re.S)]


def sha(der):
    return hashlib.sha256(der).hexdigest()


def element(b, i):
    """The DER element at i: its tag, where its content starts, where it ends."""
    tag, n, i = b[i], b[i + 1], i + 2
    if n & 0x80:
        k = n & 0x7F
        n, i = int.from_bytes(b[i:i + k], "big"), i + k
    return tag, i, i + n


def inside(b, a, z):
    """The elements between a and z: (tag, start, content, end) of each."""
    out = []
    while a < z:
        tag, c, e = element(b, a)
        out.append((tag, a, c, e))
        a = e
    return out


def names(der):
    """(the subject's own name, whether the certificate names itself as its issuer)."""
    _, a, z = element(der, 0)
    _, _, a, z = inside(der, a, z)[0]
    part = [p for p in inside(der, a, z) if p[0] != 0xA0]  # serial, signature, issuer, dates, subject
    issuer, subject = part[2], part[4]
    got = {}
    for _, _, a, z in inside(der, subject[2], subject[3]):
        for _, _, a2, z2 in inside(der, a, z):
            kind, value = inside(der, a2, z2)[:2]
            text = der[value[2]:value[3]].decode("utf-16-be" if value[0] == 30 else "utf-8", "replace")
            got.setdefault(der[kind[2]:kind[3]], text)
    name = got.get(b"\x55\x04\x03") or got.get(b"\x55\x04\x0b") or got.get(b"\x55\x04\x0a") or "(no name)"
    plain = unicodedata.normalize("NFKD", name).encode("ascii", "ignore").decode()
    return plain, der[issuer[1]:issuer[3]] == der[subject[1]:subject[3]]


def mozilla():
    """tools/mozilla-roots.txt: {SHA-256: name}, and where the list is from."""
    with open(LIST, encoding="utf-8") as f:
        lines = f.read().splitlines()
    return dict(l.split("  ", 1) for l in lines if l and not l.startswith("#")), lines[0].lstrip("# ")


def check(path=OURS):
    """What is wrong with a list of roots (nothing: an empty list), and how many it holds."""
    with open(path, encoding="utf-8") as f:
        text = f.read()
    known, _ = mozilla()
    ders, wrong = certs(text), []
    if not ders:
        wrong.append("no certificate in it")
    seen = set()
    for d in ders:
        h, (name, own) = sha(d), names(d)
        if h in WITHDRAWN:
            wrong.append("%s (%s) is withdrawn: its issuers' keys were compromised" % (name, h[:16]))
        elif h not in known:
            wrong.append("%s (%s) is not on Mozilla's list (tools/mozilla-roots.txt)" % (name, h[:16]))
        if not own:
            wrong.append("%s (%s) is no root: somebody else issued it" % (name, h[:16]))
        if h in seen:
            wrong.append("%s (%s) is there twice" % (name, h[:16]))
        seen.add(h)
    if os.path.abspath(path) == OURS:
        # the engine's own list says above each certificate which one it is
        said = re.findall(r"^# (.+)\n# SHA-256 ([0-9a-f]{64})\n-----BEGIN CERTIFICATE-----$", text, re.M)
        if said != [(names(d)[0], sha(d)) for d in ders]:
            wrong.append("a name or a SHA-256 written above a certificate is not that certificate's")
    return wrong, len(ders)


def make(out_pem, out_list):
    import certifi
    for p in (out_pem, out_list):
        if os.path.exists(p):
            sys.exit("STOP: %s is there already" % p)
    broken = [l for l in subprocess.run(["dpkg", "-V", "ca-certificates"], capture_output=True, text=True).stdout.splitlines()
              if PACKAGE in l]
    if broken:
        sys.exit("STOP: the package's files are not as it installed them:\n" + "\n".join(broken))
    version = subprocess.run(["dpkg-query", "-W", "-f", "${Version}", "ca-certificates"], capture_output=True, text=True, check=True).stdout
    bundle = "(its version is not in the package's changelog)"
    for log in ("changelog.gz", "changelog.Debian.gz"):
        p = "/usr/share/doc/ca-certificates/" + log
        if os.path.exists(p):
            m = re.search(r"certificate authority bundle to version (\S+)", gzip.open(p, "rt", encoding="utf-8").read())
            bundle = m.group(1).rstrip(".") if m else bundle
            break
    with open(certifi.where(), encoding="utf-8") as f:
        second = {sha(d): names(d)[0] for d in certs(f.read())}
    with open("/etc/ca-certificates.conf", encoding="utf-8") as f:
        chosen = [l.strip() for l in f if l.startswith("mozilla/")]
    take = []
    for rel in chosen:
        with open(PACKAGE + rel, encoding="utf-8") as f:
            for d in certs(f.read()):
                if sha(d) in WITHDRAWN:
                    sys.exit("STOP: the package still has %s" % names(d)[0])
                if sha(d) not in second:
                    sys.exit("STOP: %s is not in certifi %s" % (names(d)[0], certifi.__version__))
                take.append((names(d)[0], sha(d), d))
    take.sort(key=lambda t: (t[0].lower(), t[1]))
    day = time.strftime("%B %d, %Y")
    with open(out_pem, "x", encoding="ascii", newline="\n") as f:
        f.write("# The engine's built-in root certificates: Mozilla's root store, bundle %s, from the files of the\n"
                "# ca-certificates package %s, checked against the package's own sums. Each is also in\n"
                "# certifi %s. %d roots, taken on %s by tools/roots.py. MPL-2.0.\n"
                "# A device file /etc/hom3os/roots.pem, when present, is used instead (trim or replace it there).\n"
                % (bundle, version, certifi.__version__, len(take), day))
        for name, h, d in take:
            f.write("\n# %s\n# SHA-256 %s\n-----BEGIN CERTIFICATE-----\n%s\n-----END CERTIFICATE-----\n"
                    % (name, h, "\n".join(textwrap.wrap(base64.b64encode(d).decode(), 64))))
    with open(out_list, "x", encoding="ascii", newline="\n") as f:
        f.write("# Mozilla's root certificates as certifi %s packs them: SHA-256 and name, %d of them\n"
                "# Written by tools/roots.py on %s. A root in client/assets/roots.pem that is not here stops the build.\n"
                % (certifi.__version__, len(second), day))
        for h, name in sorted(second.items(), key=lambda t: (t[1].lower(), t[0])):
            f.write("%s  %s\n" % (h, name))
    print("%s: %d roots, SHA-256 %s" % (out_pem, len(take), hashlib.sha256(open(out_pem, "rb").read()).hexdigest()))
    left = [n for h, n in second.items() if h not in {t[1] for t in take}]
    print("in certifi %s and not taken: %s" % (certifi.__version__, ", ".join(sorted(left)) or "none"))
    return 0


def main(args):
    if len(args) == 3 and args[0] == "make":
        return make(args[1], args[2])
    if args and not (len(args) == 2 and args[0] == "check"):
        print(__doc__)
        return 2
    path = args[1] if args else OURS
    wrong, n = check(path)
    for w in wrong:
        print("   FAIL roots: " + w)
    if wrong:
        print("ROOTS FAIL (%d of the list's %d certificates and names are wrong)" % (len(wrong), n))
        return 1
    print("ROOTS PASS (%d, each among %s)" % (n, mozilla()[1].split(":")[0]))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
