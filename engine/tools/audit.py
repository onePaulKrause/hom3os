#!/usr/bin/env python3
"""Static audits for the native client, the first step of tools/build.sh.
    python3 tools/audit.py [KERNEL_TREE]   (the HOM3OS kernel's source tree, optional: copy checks)
Checks: delimiters balance; every module path used exists; unsafe only where allowed;
no crates; copies of the kernel's fonts and themes are byte-identical; the model and
the port share constants and node types; nothing prints cookie or field values; the root
certificates are Mozilla's and no others (tools/roots.py)."""
import hashlib, os, re, sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
SRC = os.path.join(ROOT, "client", "src")
UNSAFE_OK = {"hom3os.rs", "js.rs"}  # js.rs: the C door to QuickJS (client/js/hom3js.c), plain C types only
RESULTS = []


def ok(cond, label):
    RESULTS.append(bool(cond))
    print(("ok   " if cond else "FAIL ") + label)


def strip_rust(t):
    """Remove comments, strings and char literals (keeps line structure)."""
    out, i, n = [], 0, len(t)
    while i < n:
        c = t[i]
        if t.startswith("//", i):
            j = t.find("\n", i)
            i = n if j < 0 else j
            continue
        if t.startswith("/*", i):
            j = t.find("*/", i + 2)
            i = n if j < 0 else j + 2
            continue
        if c == 'b' and i + 1 < n and t[i + 1] == '"':
            i += 1
            c = '"'
        if c == '"':
            j = i + 1
            while j < n and t[j] != '"':
                j += 2 if t[j] == "\\" else 1
            out.append('""')
            i = j + 1
            continue
        if c == "'":
            m = re.match(r"'(\\.|\\u\{[0-9a-fA-F]+\}|[^'\\])'", t[i:])
            if m:
                out.append("' '")
                i += m.end()
                continue
        out.append(c)
        i += 1
    return "".join(out)


# a function name defined twice in one impl block, one trait or at module level fails to compile
def dup_fns(root):
    found = []
    for f in sorted(os.listdir(root)):
        if not f.endswith(".rs"):
            continue
        lines = open(os.path.join(root, f), encoding="utf-8").read().split("\n")
        impl, seen = None, {}
        for i, ln in enumerate(lines):
            m = re.match(r"^(?:pub(?:\([^)]*\))?\s+)?(?:impl(?:<[^>]*>)?|trait)\s+(.+?)\s*\{\s*$", ln)
            if m:
                impl = m.group(1)
            elif ln.startswith("}"):
                impl = None if not ln.startswith("} else") else impl
            fm = re.match(r"^( {0}| {4})(?:pub(?:\([^)]*\))?\s+)?fn\s+(\w+)", ln)
            if not fm:
                continue
            level = impl if fm.group(1) else None
            j = i - 1
            while j >= 0 and (lines[j].strip().startswith("///") or lines[j].strip().startswith("#[allow") or not lines[j].strip()):
                j -= 1
            cfg = lines[j].strip() if j >= 0 and lines[j].strip().startswith("#[cfg") else ""
            key = (level, fm.group(2))
            seen.setdefault(key, []).append((i + 1, cfg))
        for (level, name), where in seen.items():
            cfgs = [c for _, c in where]
            pair = len(where) == 2 and sorted(cfgs) == sorted(["#[cfg(quickjs)]", "#[cfg(not(quickjs))]"])
            if len(where) > 1 and not pair:
                found.append("%s: fn %s defined %d times (lines %s)" % (f, name, len(where), ", ".join(str(l) for l, _ in where)))
    return found


# a Python function or class defined twice at one level: the second silently replaces the first
def dup_py(path):
    found = []
    seen = {}
    scope = ""
    for i, ln in enumerate(open(path, encoding="utf-8").read().split("\n")):
        m = re.match(r"^(class|def)\s+(\w+)", ln)
        if m:
            seen.setdefault(("", m.group(2)), []).append(i + 1)
            scope = m.group(2) if m.group(1) == "class" else ""
            continue
        mm = re.match(r"^    def\s+(\w+)", ln)
        if mm and scope:
            seen.setdefault((scope, mm.group(1)), []).append(i + 1)
        elif ln and not ln[0].isspace() and not ln.startswith("#") and not ln.startswith(")"):
            scope = scope if ln.startswith("@") else ""
    for (sc, name), where in seen.items():
        if len(where) > 1:
            found.append("%s: %s%s defined %d times (lines %s)" % (os.path.basename(path), (sc + "." if sc else ""), name, len(where), ", ".join(str(x) for x in where)))
    return found


def main(kdir):
    files = sorted(f for f in os.listdir(SRC) if f.endswith(".rs"))
    code = {f: open(os.path.join(SRC, f), encoding="utf-8").read() for f in files}
    bare = {f: strip_rust(t) for f, t in code.items()}
    for f in files:
        b = bare[f]
        bal = all(b.count(a) == b.count(z) for a, z in ("()", "[]", "{}"))
        ok(bal, "%s: () [] {} balance" % f)
    # unsafe only in the platform file
    for f in files:
        if "unsafe" in bare[f] and f not in UNSAFE_OK:
            ok(False, "%s: unsafe outside hom3os.rs" % f)
    ok(True, "unsafe only in: %s" % ", ".join(sorted(f for f in files if "unsafe" in bare[f])))
    # no third-party crates
    cargo = open(os.path.join(ROOT, "client", "Cargo.toml")).read()
    deps = re.search(r"\[dependencies\]([^\[]*)", cargo)
    ok(deps is not None and deps.group(1).strip() == "", "Cargo.toml: no dependencies (standard library only)")
    for f in files:
        for m in re.finditer(r"\bextern crate\s+(\w+)", bare[f]):
            ok(False, "%s: extern crate %s" % (f, m.group(1)))
    # module paths: crate::m::{a, b} and m::name( must exist as pub items
    pub_items = {}
    for f in files:
        mod = f[:-3]
        pub_items[mod] = set(re.findall(r"\bpub\s+(?:const|static|fn|struct|enum|mod|type|trait)\s+(\w+)", bare[f]))
    lib_mods = set(re.findall(r"\bpub mod (\w+);", bare.get("lib.rs", "")))
    ok(lib_mods == {f[:-3] for f in files if f not in ("lib.rs", "main.rs")}, "lib.rs declares every module: %s" % ", ".join(sorted(lib_mods)))
    missing = []
    for f in files:
        b = bare[f]
        for m in re.finditer(r"use (?:crate|hom3nfe)::(\w+)::\{([^}]*)\}", b):
            mod, items = m.group(1), [x.strip() for x in m.group(2).split(",") if x.strip()]
            for it in items:
                if it != "self" and it not in pub_items.get(mod, set()):
                    missing.append("%s: %s::%s" % (f, mod, it))
        for m in re.finditer(r"use (?:crate|hom3nfe)::(\w+)::(\w+);", b):
            if m.group(2) not in pub_items.get(m.group(1), set()):
                missing.append("%s: %s::%s" % (f, m.group(1), m.group(2)))
        for mod in pub_items:
            for m in re.finditer(r"(?<![\w:])%s::(\w+)\s*[(!]" % mod, b):
                name = m.group(1)
                if name not in pub_items[mod] and not name[0].isupper():
                    missing.append("%s: %s::%s(" % (f, mod, name))
    ok(not missing, "every imported or called module item exists" + ("" if not missing else ": " + "; ".join(sorted(set(missing))[:12])))
    # methods called on our own types exist (fn names defined anywhere in the crate)
    defined = set()
    for f in files:
        defined |= set(re.findall(r"\bfn\s+(\w+)", bare[f]))
    std_methods = set("""as_secs as_nanos clamp div_euclid duration_since exp wrapping_add finish hash new len push pop clear retain iter rev find map filter collect clone to_string as_str chars count
        enumerate is_empty max min contains starts_with ends_with split splitn trim trim_matches parse unwrap_or unwrap_or_else
        unwrap_or_default and_then or_else ok map_err is_some is_none take cloned extend_from_slice truncate get as_ptr as_mut_ptr
        to_vec find_map position flatten into_iter abs chain sort_by_key saturating_sub elapsed as_millis read write_all read_exact set_read_timeout
        set_write_timeout to_ascii_lowercase eq_ignore_ascii_case strip_prefix bytes any all copy_from_slice to_be_bytes from_le_bytes
        to_lowercase to_uppercase repeat push_str remove encode_utf16 encode_utf8 is_finite as_bytes is_ascii_digit is_control as_raw_fd
        custom_flags open spawn name sum lines with_capacity from_utf8_lossy into_owned to_owned join join_all
        as_ref as_slice into is_ok next ok_or_else write as_deref into_bytes is_ascii_alphanumeric
        as_mut borrow borrow_mut ceil checked_add checked_sub keys push_back seek trailing_zeros try_reserve_exact wait_timeout contains_key display file_name floor insert is_err is_file
        powi sort sqrt to_string_lossy with extend iter_mut last stack_size rsplit first filter_map round nth copy_within unsigned_abs clone fetch_add zip set wrapping_mul split_once raw_os_error drain kind append get_mut is_null fetch_sub recv_timeout send lock recv copied or signum trim_end trunc atan2 chunks cos sin tan to_ascii_uppercase to_radians windows is_dir metadata parent trim_start_matches cmp is_ascii_alphabetic is_ascii_hexdigit is_ascii_whitespace is_char_boundary last_mut len_utf8 rposition sort_by unwrap_or_default set_hook payload downcast_ref location file line cloned fold is_ascii_lowercase is_whitespace rfind split_whitespace take_while trim_start flat_map rem_euclid replace strip_suffix trim_end_matches strip_prefix from_str_radix borrow borrow_mut floor is_ascii_digit
        to_bits is_nan leading_zeros entry or_default or_insert_with get_or_insert_with ok_or split_at_mut spawn_scoped as_secs_f64
        wrapping_sub wrapping_neg wrapping_abs wrapping_div wrapping_rem wrapping_shl wrapping_shr
        ln powf asin acos atan sinh cosh tanh
        dedup get_or_init into_inner is_zero partition_point peekable rotate_left saturating_duration_since sort_unstable try_recv
        as_micros checked_mul chunks_mut create_new div_ceil exists insert_str ip is_ascii is_broadcast is_link_local is_loopback
        is_multicast is_private is_unspecified octets overflowing_add overflowing_sub read_to_end rotate_right saturating_add set_len
        set_nodelay then to_ipv4_mapped to_le_bytes to_socket_addrs binary_search pop_front min_by_key or_insert count_ones is_some_and char_indices rsplitn
        as_deref_mut hypot
        exp2 fract is_sign_negative log10 log2 next_power_of_two notify_all partial_cmp values_mut wait""".split())
    unknown = set()
    for f in files:
        for m in re.finditer(r"\.(\w+)\s*\(", bare[f]):
            nm = m.group(1)
            if nm not in defined and nm not in std_methods:
                unknown.add(nm)
    ok(not unknown, "methods called are ours or known std methods" + ("" if not unknown else ": " + ", ".join(sorted(unknown))))
    # the web window: only web.rs connects beyond this device (http.rs is the app's, loopback
    # only; main.rs is the PC's checks); the window never touches the app's client or cookies;
    # the PC checks' test settings (local test sites, a fixed time) are set by main.rs alone
    connects = sorted(f for f in files if re.search(r"TcpStream::connect", bare[f]) and f not in ("http.rs", "web.rs", "main.rs"))
    ok(not connects, "only web.rs opens connections beyond this device" + ("" if not connects else ": " + ", ".join(connects)))
    # sound: the device is opened in hom3os.rs alone (a page's scripts reach the mixer, never
    # the device), and nothing in the engine opens a microphone
    snd = sorted(f for f in files if "/dev/hom3/sound\"" in code[f] and f != "hom3os.rs")
    mic = sorted(f for f in files if re.search(r"/dev/hom3/mic|getUserMedia", bare[f]) or "/dev/hom3/mic\"" in code[f])
    ok(not snd and not mic, "only hom3os.rs opens the sound device, and nothing opens a microphone" + ("" if not (snd or mic) else ": " + ", ".join(snd + mic)))
    hb = bare["http.rs"]
    addrs = re.findall(r"SocketAddrV4::new\(([^;]*)\)", hb)
    http_ok = ("to_socket_addrs" not in hb and "SocketAddr::" not in hb and "parse::<SocketAddr" not in hb and "parse::<std::net" not in hb and addrs
               and all(a.startswith("Ipv4Addr::new(127, 0, 0, 1)") for a in addrs)
               and all("&addr" in l for l in hb.splitlines() if "TcpStream::connect" in l))
    ok(http_ok, "http.rs (the app's client) connects to 127.0.0.1 alone")
    apart = sorted(f for f in ("web.rs", "tls.rs", "browse.rs", "cert.rs") if re.search(r"\bhttp::|\bJar\b|\.jar\b", bare.get(f, "")))
    ok(not apart, "the web window's network side never uses the app's client or its cookies" + ("" if not apart else ": " + ", ".join(apart)))
    # nor the app's page runtime: it never starts in the web window, the window's client holds
    # no app session (the app's client under it keeps it; app_jar borrows it for the app's own
    # control line), and a site's own engine markings (data-h3, data-j, data-cv) are dropped
    raw = lambda f: open(os.path.join(ROOT, "client", "src", f), encoding="utf-8").read()
    ab = raw("app.rs")
    def body(src, name):
        k = src.find("fn " + name + "(")
        return src[k:src.find("\n    fn ", k + 1)] if k >= 0 else ""
    guarded = all("if self.web.is_some()" in body(ab, n) for n in ("js_start", "js_pump"))
    no_jar = "w.jar = " not in body(ab, "open_web") and "self.jar" not in body(ab, "web_watch")
    marks = all(m in raw("browse.rs") for m in ('k != "data-h3"', 'k != "data-j"', 'k != "data-cv"', '!k.starts_with("on")'))
    ok(guarded and no_jar and marks, "the app's page runtime never runs in the web window, and the window holds no app session")
    # the window's quieter, safer ways:
    # plain http tried over https first and asked for; cookies only over https; an encrypted
    # page's parts never fetched in the clear; the Fetch standard's bad ports refused; sites
    # named in the log by a per-boot code; a User-Agent that names no product, system or chip;
    # a connection's keys zeroed as they go
    wr = raw("web.rs")
    fa = body(wr, "fetch_any")
    https_first = "secure_twin()" in fa and "HTTP_ONLY" in fa and "Web::refused(&url)" in fa
    cookies_tls = "let jar = if u.https()" in wr and "if u.https() && u.site() == self.page_site" in wr
    ports = "bad_port(u.port)" in body(wr, "refused") and "Web::refused(u)" in body(wr, "connect")
    mixed = raw("browse.rs").count("part_address(&r.url,") >= 2
    ok(https_first and cookies_tls and ports and mixed, "the web window goes over https first, asks before plain http, keeps cookies to https, never fetches an encrypted page's parts in the clear, and refuses other services' ports")
    floor = "now: Some(Web::now())" in body(wr, "connect") and ".max(BUILT)" in body(wr, "now")
    ok(floor, "certificates are checked against the device's clock, never earlier than the day this engine was built")
    # the JavaScript engine's source travels with this source, pinned, and no build goes on without it
    import hashlib
    qd = os.path.join(ROOT, "third_party", "quickjs")
    pin = {l.split()[1]: l.split()[0] for l in open(os.path.join(ROOT, "tools", "quickjs.sha256")) if l.strip() and not l.startswith("#")}
    have = {f: hashlib.sha256(open(os.path.join(qd, f), "rb").read()).hexdigest() for f in sorted(os.listdir(qd))} if os.path.isdir(qd) else {}
    qsh = open(os.path.join(ROOT, "tools", "quickjs.sh")).read()
    bsh = open(os.path.join(ROOT, "tools", "build.sh")).read()
    dsh = open(os.path.join(ROOT, "tools", "build-device.sh")).read()
    stops = ("Downloads" not in qsh and "sh tools/quickjs.sh || {" in bsh
             and "STOP: the engine would have no JavaScript" in bsh and "STOP: no QuickJS for the device" in dsh)
    ok(bool(pin) and pin == have and stops, "QuickJS is third_party/quickjs, every file pinned by sha256 and none beside them, and the PC and device builds stop rather than build without it")
    ua = re.search(r'pub const USER_AGENT: &str = "([^"]*)"', wr)
    ok(ua is not None and not re.search(r"HOM3|aarch64|arm|Linux|HOM3OS", ua.group(1)), "the window's User-Agent names no product, system or chip")
    named = [l.strip()[:70] for l in ab.splitlines() if "eprintln!(\"engine: web" in l and re.search(r"[\(,]\s*(u|url|b\.url)\.host\b", l) and "site_code" not in l]
    ok(not named, "the log names the window's sites by a code for the boot, not by name" + ("" if not named else ": " + " | ".join(named)))
    tb, aes = raw("tls.rs"), raw("aes.rs")
    ok("impl Drop for Keys" in tb and "impl Drop for Aead" in tb and "Drop for Tls<S>" in tb and "impl Drop for Aes" in aes, "a connection's keys are zeroed when it ends")
    seams = sorted(f for f in files if "test_hosts" in bare[f] and f not in ("web.rs", "main.rs"))
    ok(not seams, "the checks' test sites and time are set by the PC program alone" + ("" if not seams else ": " + ", ".join(seams)))
    twice = dup_fns(os.path.join(ROOT, "client", "src"))
    ok(not twice, "no function defined twice in one impl block or file (cfg pairs aside)" + ("" if not twice else ": " + "; ".join(twice)))
    twice_py = []
    for rel in (("server", "hom3os_screens.py"), ("model", "layout_model.py"), ("model", "nfe_model.py"), ("tools", "mockapp.py"), ("tools", "audit.py"), ("tools", "templates_check.py"), ("tools", "layoutcheck.py"), ("tools", "csscheck.py")):
        pth = os.path.join(ROOT, *rel)
        if os.path.isfile(pth):
            twice_py += dup_py(pth)
    ok(not twice_py, "no Python function or class defined twice (the second would replace the first)" + ("" if not twice_py else ": " + "; ".join(twice_py[:6])))
    # model <-> port: constants and node types
    model = open(os.path.join(ROOT, "model", "nfe_model.py"), encoding="utf-8").read()
    mconst = dict(re.findall(r"^(BAR_H|PAD|GAP|CARD_PAD|BTN_H|FIELD_H|RADIUS|KB_H|TOAST_H|NAV_H)_BASE = (\d+)", model, re.M))
    rconst = dict(re.findall(r"pub const (BAR_H|PAD|GAP|CARD_PAD|BTN_H|FIELD_H|RADIUS|KB_H|TOAST_H|NAV_H)_BASE: i32 = (\d+);", code["view.rs"]))
    ok(mconst == rconst and len(mconst) == 10, "model and port share the 10 layout constants")
    mtypes = set(re.findall(r'k == "(\w+)"', model)) | set(re.findall(r'k in \("(\w+)", "(\w+)"\)', model) and sum(re.findall(r'k in \("(\w+)", "(\w+)"\)', model), ()))
    rtypes = set(re.findall(r'"(\w+)"(?: \| "(?:\w+)")* =>', code["view.rs"])) | set(re.findall(r'\| "(\w+)" =>', code["view.rs"]))
    node_types = {"column", "screen", "row", "card", "text", "kv", "list", "item", "table", "button", "field", "toggle",
                  "select", "divider", "spacer", "badge", "progress", "image"}
    ok(node_types <= mtypes and node_types <= rtypes, "model and port both handle the 18 node types of the DESK vocabulary")
    # no values in logs
    leaks = []
    for f in files:
        for ln in code[f].splitlines():
            if re.search(r"(println|eprintln|print|format)!", ln) and re.search(r"cookies|jar\.header|fields|\.field\(|pin\b", ln):
                if "jar.count()" not in ln and "fields:" not in ln:
                    leaks.append(f + ": " + ln.strip()[:80])
    ok(not leaks, "no cookie or field values printed" + ("" if not leaks else ": " + " | ".join(leaks)))
    # a visibility keyword cut off from its item (an edit that split `pub` from `const`)
    split_pub = ["%s:%d" % (name, i) for name, text in code.items() for i, line in enumerate(text.splitlines(), 1)
                 if re.search(r"\bpub(\([^)]*\))?\s*(//|$)", line)]
    ok(not split_pub, "every `pub` is followed by its item" + ("" if not split_pub else ": " + ", ".join(split_pub[:6])))
    # portability: the panel size is read at run time (SCREEN_INFO / HOM3_PANEL), never fixed
    fixed = []
    for name, text in list(code.items()) + [("model/nfe_model.py", model)]:
        for i, line in enumerate(text.splitlines(), 1):
            code = line.split("//")[0] if name.endswith(".rs") else line.split("#")[0]
            if re.search(r"\b(800|1280)\b", code) and "AtomicI32::new" not in code and not code.strip().startswith("W, H = 800, 1280") \
                    and "default" not in line.lower():
                fixed.append("%s:%d" % (name, i))
    ok(not fixed, "panel size read at run time, nowhere fixed" + ("" if not fixed else ": " + ", ".join(fixed[:8])))
    # the page runtime decodes the same named characters as the engine's HTML parser (a page's
    # &minus; or &ldquo; must not reach the screen as text when its scripts run)
    ents_rs = dict(re.findall(r'\("([a-zA-Z0-9]+)", "((?:[^"\\]|\\.)*)"\)', re.search(r"const ENTITIES: &\[\(&str, &str\)\] = &\[(.*?)\];", open(os.path.join(ROOT, "client", "src", "html.rs"), encoding="utf-8").read(), re.S).group(1)))
    ent_js = re.search(r"^  var ENT = \{(.*)\};$", open(os.path.join(ROOT, "client", "js", "dom.js"), encoding="utf-8").read(), re.M)
    ents_js = set(re.findall(r"(?:^|, )([a-zA-Z0-9]+): ", ent_js.group(1).strip())) if ent_js else set()
    ok(ents_js == set(ents_rs), "the page runtime knows the HTML parser's %d named characters" % len(ents_rs) + ("" if ents_js == set(ents_rs) else ": " + ", ".join(sorted(set(ents_rs) ^ ents_js)[:8])))
    # the roots the web window trusts: each on Mozilla's list as another packager has it, none that
    # was withdrawn, each named above it as what it is
    import roots
    wrong, count = roots.check()
    ok(not wrong, "each of the engine's %d root certificates is on Mozilla's list" % count + ("" if not wrong else ": " + "; ".join(wrong[:4])))
    # what is kept as the kernel has it is byte-identical
    if kdir:
        def h(p):
            return hashlib.sha256(open(p, "rb").read()).hexdigest()
        same = all(h(os.path.join(SRC, "font.rs")) == h(os.path.join(kdir, "src", "font.rs")) and
                   h(os.path.join(ROOT, "client", "assets", a)) == h(os.path.join(kdir, "assets", a))
                   for a in ("ui.alpha", "title.alpha", "small.alpha"))
        ok(same, "font.rs and the three glyph atlases match the kernel's byte for byte")
        ui = [l for l in open(os.path.join(kdir, "src", "ui.rs")).read().splitlines() if l.strip().startswith("Theme { name:")]
        th = [l for l in code["theme.rs"].splitlines() if l.strip().startswith("Theme { name:")]
        ok(ui == th and len(th) == 5, "theme.rs carries the kernel's five theme lines verbatim")
    else:
        print("note: no kernel tree given; copy checks skipped")
    bad = RESULTS.count(False)
    print(("AUDIT PASS (%d checks)" % len(RESULTS)) if not bad else ("AUDIT FAIL (%d of %d checks)" % (bad, len(RESULTS))))
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1] if len(sys.argv) > 1 else None))
