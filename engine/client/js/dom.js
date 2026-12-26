// The engine's page runtime: the app's page as a live document its own scripts run against.
// Runs inside QuickJS (MIT) through the C door; the engine talks to it only in strings:
//   __h3_load(json)    the page (html, url, the code of its external scripts) -> runs its scripts
//   __h3_state()       what the page wants now: its html when it changed, network requests,
//                      a navigation, alerts, when the next timer is due
//   __h3_answer(json)  answers to the page's requests (the engine fetched them)
//   __h3_tick(ms)      timers due by then
//   __h3_click(id)     a tap on an element with a handler (data-h3 "js")
//   __h3_input(json)   typed text into a field the page's scripts watch
// The engine lays out the html it gets back; nothing here draws.
(function (G) {
  "use strict";
  // ---------------------------------------------------------------- numbers and dates, en-US
  // QuickJS has no Intl: a number's toLocaleString gave 1234567 (no grouping) and a time
  // 08:05 PM. Where the host has no Intl of its own, pages get these (as a browser in en-US).
  if (typeof G.Intl === "undefined") (function () {
    var SYM = { USD: "$", EUR: "\u20ac", GBP: "\u00a3", JPY: "\u00a5", INR: "\u20b9", KRW: "\u20a9", CAD: "CA$", AUD: "A$", MXN: "MX$", CNY: "CN\u00a5" };
    // x >= 0, finite: its digits rounded half away from zero at maxF fraction digits
    function digits(x, minF, maxF) {
      var s = String(x), e = 0, m = /e([+-]\d+)$/.exec(s);
      if (m) { e = +m[1]; s = s.slice(0, m.index); }
      var dot = s.indexOf("."), ip = dot < 0 ? s : s.slice(0, dot), fp = dot < 0 ? "" : s.slice(dot + 1);
      var all = ip + fp, point = ip.length + e;
      if (point < 0) { all = new Array(-point + 1).join("0") + all; point = 0; }
      if (point > all.length) all += new Array(point - all.length + 1).join("0");
      ip = all.slice(0, point) || "0"; fp = all.slice(point);
      if (fp.length > maxF) {
        var up = fp.charCodeAt(maxF) >= 53;
        fp = fp.slice(0, maxF);
        if (up) {
          var t = (ip + fp).split(""), i = t.length - 1;
          while (i >= 0) { if (t[i] === "9") { t[i] = "0"; i--; } else { t[i] = String.fromCharCode(t[i].charCodeAt(0) + 1); break; } }
          if (i < 0) t.unshift("1");
          var r = t.join(""); ip = r.slice(0, r.length - fp.length) || "0"; fp = r.slice(r.length - fp.length);
        }
      }
      fp = fp.replace(/0+$/, ""); while (fp.length < minF) fp += "0";
      return [ip.replace(/^0+(?=\d)/, ""), fp];
    }
    function fracs(o) {
      var style = o.style || "decimal", cur = String(o.currency || "USD").toUpperCase();
      var dmin = style === "currency" ? (cur === "JPY" || cur === "KRW" ? 0 : 2) : 0, dmax = style === "currency" ? dmin : style === "percent" ? 0 : 3;
      var minF = o.minimumFractionDigits, maxF = o.maximumFractionDigits;
      if (minF == null) minF = maxF != null ? Math.min(dmin, maxF) : dmin;
      if (maxF == null) maxF = Math.max(minF, dmax);
      minF = Math.max(0, Math.min(20, minF | 0));
      return [minF, Math.max(minF, Math.min(20, maxF | 0))];
    }
    function fmtNum(x, o) {
      x = Number(x); o = o || {};
      var style = o.style || "decimal", cur = String(o.currency || "USD").toUpperCase(), f = fracs(o);
      if (isNaN(x)) return "NaN";
      var neg = x < 0 || (x === 0 && 1 / x < 0), a = Math.abs(x), suffix = "", body;
      if (style === "percent") a *= 100;
      if (!isFinite(a)) body = "\u221e";
      else {
        if (o.notation === "compact") {
          var units = ["", "K", "M", "B", "T"], k = 0;
          while (a >= 999.5 && k < 4) { a /= 1000; k++; }
          if (k && o.maximumFractionDigits == null) f = [0, a < 9.95 ? 1 : 0];
          suffix = units[k];
        }
        var dg = o.maximumSignificantDigits ? digits(Number(a.toPrecision(Math.max(1, Math.min(21, o.maximumSignificantDigits | 0)))), 0, 20) : digits(a, f[0], f[1]);
        var ip = dg[0];
        if (o.minimumIntegerDigits) while (ip.length < (o.minimumIntegerDigits | 0)) ip = "0" + ip;
        if (o.useGrouping !== false && o.useGrouping !== "false") ip = ip.replace(/\B(?=(\d{3})+(?!\d))/g, ",");
        body = ip + (dg[1] ? "." + dg[1] : "") + suffix;
      }
      if (style === "percent") body += "%";
      if (style === "currency") body = (SYM[cur] || cur + "\u00a0") + body;
      var sign = neg ? "-" : (o.signDisplay === "always" || (o.signDisplay === "exceptZero" && a !== 0)) ? "+" : "";
      return sign + body;
    }
    var MON = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    var DAY = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    function two(n) { return n < 10 ? "0" + n : String(n); }
    function word(list, i, how) { var w = list[i]; return how === "long" ? w : how === "narrow" ? w[0] : w.slice(0, 3); }
    function zoneName() {
      var off = new Date().getTimezoneOffset();
      return off === 0 ? "UTC" : "Etc/GMT" + (off > 0 ? "+" : "-") + Math.abs(Math.round(off / 60));
    }
    function fmtDate(d, o, defDate, defTime) {
      if (!(d instanceof Date)) d = new Date(d === undefined ? Date.now() : d);
      if (isNaN(d.getTime())) return "Invalid Date";
      o = o || {};
      var q = {}, k;
      for (k in o) q[k] = o[k];
      if (q.dateStyle) {
        var ds = q.dateStyle; q.year = "numeric"; q.day = "numeric";
        q.month = ds === "short" ? "numeric" : ds === "medium" ? "short" : "long";
        if (ds === "short") q.year = "2-digit";
        if (ds === "full") q.weekday = "long";
      }
      if (q.timeStyle) { q.hour = "numeric"; q.minute = "2-digit"; if (q.timeStyle !== "short") q.second = "2-digit"; }
      if (!(q.weekday || q.year || q.month || q.day || q.hour || q.minute || q.second || q.dateStyle || q.timeStyle)) {
        if (defDate) { q.year = "numeric"; q.month = "numeric"; q.day = "numeric"; }
        if (defTime) { q.hour = "numeric"; q.minute = "2-digit"; q.second = "2-digit"; }
      }
      var utc = q.timeZone === "UTC" || q.timeZone === "Etc/UTC" || q.timeZone === "GMT";
      var Y = utc ? d.getUTCFullYear() : d.getFullYear(), M = utc ? d.getUTCMonth() : d.getMonth(), D = utc ? d.getUTCDate() : d.getDate(),
        W = utc ? d.getUTCDay() : d.getDay(), h = utc ? d.getUTCHours() : d.getHours(), mi = utc ? d.getUTCMinutes() : d.getMinutes(), se = utc ? d.getUTCSeconds() : d.getSeconds();
      var yr = q.year === "2-digit" ? two(Y % 100) : String(Y), dy = q.day === "2-digit" ? two(D) : String(D), date = "";
      if (q.month === "numeric" || q.month === "2-digit") {
        var mp = [];
        mp.push(q.month === "2-digit" ? two(M + 1) : String(M + 1));
        if (q.day) mp.push(dy);
        if (q.year) mp.push(yr);
        date = mp.join("/");
        if (q.weekday) date = word(DAY, W, q.weekday) + ", " + date;
      } else if (q.month) {
        date = word(MON, M, q.month);
        if (q.day) date += " " + dy;
        if (q.year) date += (q.day ? ", " : " ") + yr;
        if (q.weekday) date = word(DAY, W, q.weekday) + ", " + date;
      } else {
        var pp = [];
        if (q.weekday) pp.push(word(DAY, W, q.weekday));
        if (q.day) pp.push(dy);
        if (q.year) pp.push(yr);
        date = pp.join(" ");
      }
      var time = "";
      if (q.hour || q.minute || q.second) {
        var h12 = q.hour12 !== false && q.hourCycle !== "h23" && q.hourCycle !== "h24", tp = [];
        if (q.hour) tp.push(h12 ? (q.hour === "2-digit" ? two(h % 12 || 12) : String(h % 12 || 12)) : two(h));
        if (q.minute) tp.push(q.hour ? two(mi) : String(mi));
        if (q.second) tp.push(two(se));
        time = tp.join(":") + (q.hour && h12 ? " " + (h < 12 ? "AM" : "PM") : "");
      }
      return date && time ? date + ", " + time : date || time;
    }
    Number.prototype.toLocaleString = function (loc, o) { return fmtNum(this.valueOf(), o); };
    Date.prototype.toLocaleString = function (loc, o) { return fmtDate(this, o, true, true); };
    Date.prototype.toLocaleDateString = function (loc, o) { return fmtDate(this, o, true, false); };
    Date.prototype.toLocaleTimeString = function (loc, o) { return fmtDate(this, o, false, true); };
    function NumberFormat(loc, o) {
      if (!(this instanceof NumberFormat)) return new NumberFormat(loc, o);
      var opts = o || {}; this.format = function (x) { return fmtNum(x, opts); }; this._o = opts;
    }
    NumberFormat.prototype.formatToParts = function (x) { return [{ type: "literal", value: this.format(x) }]; };
    NumberFormat.prototype.resolvedOptions = function () {
      var f = fracs(this._o);
      return { locale: "en-US", numberingSystem: "latn", style: this._o.style || "decimal", currency: this._o.currency, minimumIntegerDigits: this._o.minimumIntegerDigits || 1,
        minimumFractionDigits: f[0], maximumFractionDigits: f[1], useGrouping: this._o.useGrouping !== false, notation: this._o.notation || "standard", signDisplay: this._o.signDisplay || "auto" };
    };
    function DateTimeFormat(loc, o) {
      if (!(this instanceof DateTimeFormat)) return new DateTimeFormat(loc, o);
      var opts = o || {}; this.format = function (d) { return fmtDate(d, opts, true, false); }; this._o = opts;
    }
    DateTimeFormat.prototype.formatToParts = function (d) { return [{ type: "literal", value: this.format(d) }]; };
    DateTimeFormat.prototype.formatRange = function (a, b) { return this.format(a) + " \u2013 " + this.format(b); };
    DateTimeFormat.prototype.resolvedOptions = function () {
      return { locale: "en-US", calendar: "gregory", numberingSystem: "latn", timeZone: this._o.timeZone || zoneName(), hour12: this._o.hour12 !== false, hourCycle: this._o.hour12 === false ? "h23" : "h12" };
    };
    function Collator(loc, o) {
      if (!(this instanceof Collator)) return new Collator(loc, o);
      var base = o && (o.sensitivity === "base" || o.sensitivity === "accent"), num = o && o.numeric;
      this.compare = function (a, b) {
        a = String(a); b = String(b); if (base) { a = a.toLowerCase(); b = b.toLowerCase(); }
        if (num) { var x = /^\d+/.exec(a), y = /^\d+/.exec(b); if (x && y && x[0] !== y[0]) return Number(x[0]) - Number(y[0]) < 0 ? -1 : 1; }
        return a < b ? -1 : a > b ? 1 : 0;
      };
    }
    Collator.prototype.resolvedOptions = function () { return { locale: "en-US", usage: "sort", sensitivity: "variant" }; };
    function PluralRules(loc, o) {
      if (!(this instanceof PluralRules)) return new PluralRules(loc, o);
      var ord = o && o.type === "ordinal";
      this.select = function (n) {
        n = Number(n);
        if (!ord) return n === 1 ? "one" : "other";
        var t = n % 10, c = n % 100;
        return t === 1 && c !== 11 ? "one" : t === 2 && c !== 12 ? "two" : t === 3 && c !== 13 ? "few" : "other";
      };
    }
    PluralRules.prototype.resolvedOptions = function () { return { locale: "en-US", type: "cardinal" }; };
    function RelativeTimeFormat(loc, o) {
      if (!(this instanceof RelativeTimeFormat)) return new RelativeTimeFormat(loc, o);
      var auto = o && o.numeric === "auto";
      this.format = function (v, unit) {
        v = Number(v); unit = String(unit).replace(/s$/, "");
        if (auto && unit === "day" && v === 0) return "today";
        if (auto && unit === "day" && v === 1) return "tomorrow";
        if (auto && unit === "day" && v === -1) return "yesterday";
        var n = Math.abs(v), w = fmtNum(n) + " " + unit + (n === 1 ? "" : "s");
        return v < 0 || (v === 0 && 1 / v < 0) ? w + " ago" : "in " + w;
      };
    }
    function ListFormat(loc, o) {
      if (!(this instanceof ListFormat)) return new ListFormat(loc, o);
      var or = o && o.type === "disjunction" ? "or" : "and";
      this.format = function (xs) { xs = Array.from(xs || []).map(String); return xs.length < 3 ? xs.join(" " + or + " ") : xs.slice(0, -1).join(", ") + ", " + or + " " + xs[xs.length - 1]; };
    }
    function locales() { return ["en-US"]; }
    [NumberFormat, DateTimeFormat, Collator, PluralRules, RelativeTimeFormat, ListFormat].forEach(function (f) { f.supportedLocalesOf = locales; });
    G.Intl = { NumberFormat: NumberFormat, DateTimeFormat: DateTimeFormat, Collator: Collator, PluralRules: PluralRules, RelativeTimeFormat: RelativeTimeFormat, ListFormat: ListFormat,
      getCanonicalLocales: function (l) { return l == null ? [] : [].concat(l).map(String); } };
  })();
  var VOID = { area: 1, base: 1, br: 1, col: 1, embed: 1, hr: 1, img: 1, input: 1, link: 1, meta: 1, param: 1, source: 1, track: 1, wbr: 1 };
  var RAW = { script: 1, style: 1, textarea: 1, title: 1 };
  // the named characters the engine's HTML parser knows (client/src/html.rs ENTITIES): the same here
  var ENT = { amp: "&", lt: "<", gt: ">", quot: "\"", apos: "'", nbsp: "\u00a0", copy: "\u00a9", reg: "\u00ae", trade: "\u2122", hellip: "\u2026", mdash: "\u2014", ndash: "\u2013", laquo: "\u00ab", raquo: "\u00bb", bull: "\u2022", middot: "\u00b7", deg: "\u00b0", times: "\u00d7", divide: "\u00f7", rarr: "\u2192", larr: "\u2190", uarr: "\u2191", darr: "\u2193", harr: "\u2194", euro: "\u20ac", pound: "\u00a3", yen: "\u00a5", cent: "\u00a2", sect: "\u00a7", para: "\u00b6", frac12: "\u00bd", frac14: "\u00bc", frac34: "\u00be", plusmn: "\u00b1", micro: "\u00b5", ouml: "\u00f6", auml: "\u00e4", uuml: "\u00fc", Ouml: "\u00d6", Auml: "\u00c4", Uuml: "\u00dc", szlig: "\u00df", eacute: "\u00e9", egrave: "\u00e8", ecirc: "\u00ea", agrave: "\u00e0", aacute: "\u00e1", ccedil: "\u00e7", ntilde: "\u00f1", oacute: "\u00f3", ograve: "\u00f2", iacute: "\u00ed", uacute: "\u00fa", ldquo: "\u201c", rdquo: "\u201d", lsquo: "\u2018", rsquo: "\u2019", sbquo: "\u201a", bdquo: "\u201e", dagger: "\u2020", Dagger: "\u2021", permil: "\u2030", lsaquo: "\u2039", rsaquo: "\u203a", ensp: "\u2002", emsp: "\u2003", thinsp: "\u2009", zwnj: "\u200c", zwj: "\u200d", shy: "\u00ad", hearts: "\u2665", spades: "\u2660", clubs: "\u2663", diams: "\u2666", check: "\u2713", cross: "\u2717", star: "\u2606", starf: "\u2605", infin: "\u221e", ne: "\u2260", le: "\u2264", ge: "\u2265", minus: "\u2212", lowast: "\u2217", radic: "\u221a", sum: "\u2211", prod: "\u220f", alpha: "\u03b1", beta: "\u03b2", gamma: "\u03b3", delta: "\u03b4", pi: "\u03c0", sigma: "\u03c3", omega: "\u03c9", Omega: "\u03a9", Delta: "\u0394", Sigma: "\u03a3", Pi: "\u03a0", mu: "\u03bc", lambda: "\u03bb", theta: "\u03b8", tau: "\u03c4", phi: "\u03c6", psi: "\u03c8", chi: "\u03c7", epsilon: "\u03b5", eta: "\u03b7", iota: "\u03b9", kappa: "\u03ba", nu: "\u03bd", omicron: "\u03bf", rho: "\u03c1", upsilon: "\u03c5", xi: "\u03be", zeta: "\u03b6", iexcl: "\u00a1", iquest: "\u00bf", ordf: "\u00aa", ordm: "\u00ba", not: "\u00ac", macr: "\u00af", acute: "\u00b4", cedil: "\u00b8", sup1: "\u00b9", sup2: "\u00b2", sup3: "\u00b3", brvbar: "\u00a6", uml: "\u00a8", curren: "\u00a4", oslash: "\u00f8", Oslash: "\u00d8", aring: "\u00e5", Aring: "\u00c5", aelig: "\u00e6", AElig: "\u00c6", eth: "\u00f0", ETH: "\u00d0", thorn: "\u00fe", THORN: "\u00de", yacute: "\u00fd", Yacute: "\u00dd", yuml: "\u00ff", Yuml: "\u0178", icirc: "\u00ee", iuml: "\u00ef", igrave: "\u00ec", ocirc: "\u00f4", otilde: "\u00f5", ucirc: "\u00fb", ugrave: "\u00f9", acirc: "\u00e2", atilde: "\u00e3", Eacute: "\u00c9", Egrave: "\u00c8", Ecirc: "\u00ca", Agrave: "\u00c0", Aacute: "\u00c1", Acirc: "\u00c2", Atilde: "\u00c3", Ccedil: "\u00c7", Ntilde: "\u00d1", Oacute: "\u00d3", Ograve: "\u00d2", Ocirc: "\u00d4", Otilde: "\u00d5", Uacute: "\u00da", Ugrave: "\u00d9", Ucirc: "\u00db", Iacute: "\u00cd", Igrave: "\u00cc", Icirc: "\u00ce", Iuml: "\u00cf", oelig: "\u0153", OElig: "\u0152", scaron: "\u0161", Scaron: "\u0160", fnof: "\u0192", circ: "\u02c6", tilde: "\u02dc", loz: "\u25ca", crarr: "\u21b5", forall: "\u2200", part: "\u2202", exist: "\u2203", empty: "\u2205", nabla: "\u2207", isin: "\u2208", notin: "\u2209", ni: "\u220b", and: "\u2227", or: "\u2228", cap: "\u2229", cup: "\u222a", int: "\u222b", there4: "\u2234", sim: "\u223c", cong: "\u2245", asymp: "\u2248", equiv: "\u2261", sub: "\u2282", sup: "\u2283", nsub: "\u2284", sube: "\u2286", supe: "\u2287", oplus: "\u2295", otimes: "\u2297", perp: "\u22a5", sdot: "\u22c5", lceil: "\u2308", rceil: "\u2309", lfloor: "\u230a", rfloor: "\u230b", lang: "\u27e8", rang: "\u27e9", prime: "\u2032", Prime: "\u2033", oline: "\u203e", frasl: "\u2044", weierp: "\u2118", image: "\u2111", real: "\u211c", alefsym: "\u2135", hArr: "\u21d4", lArr: "\u21d0", rArr: "\u21d2", uArr: "\u21d1", dArr: "\u21d3", QUOT: "\"", AMP: "&", LT: "<", GT: ">" };
  function decode(s) {
    return s.indexOf("&") < 0 ? s : s.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);/g, function (m, e) {
      if (e[0] === "#") { var n = e[1] === "x" || e[1] === "X" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10); return isNaN(n) ? m : String.fromCodePoint(n); }
      return ENT.hasOwnProperty(e) ? ENT[e] : m;
    });
  }
  function escText(s) { return String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;"); }
  function escAttr(s) { return String(s).replace(/&/g, "&amp;").replace(/"/g, "&quot;").replace(/</g, "&lt;"); }

  // ---------------------------------------------------------------- nodes
  var nextId = 1;
  var PTR_EVENT = /^(pointer|mouse|touch)/, wantsPtr = false;
  function Node() {}
  Node.prototype = {
    get firstChild() { return this.childNodes[0] || null; },
    get lastChild() { return this.childNodes[this.childNodes.length - 1] || null; },
    get nextSibling() { var p = this.parentNode; if (!p) return null; var i = p.childNodes.indexOf(this); return p.childNodes[i + 1] || null; },
    get previousSibling() { var p = this.parentNode; if (!p) return null; var i = p.childNodes.indexOf(this); return i > 0 ? p.childNodes[i - 1] : null; },
    get parentElement() { var p = this.parentNode; return p && p.nodeType === 1 ? p : null; },
    get ownerDocument() { return doc; },
    contains: function (o) { for (var n = o; n; n = n.parentNode) if (n === this) return true; return false; },
    getRootNode: function () { var n = this; while (n.parentNode) n = n.parentNode; return n; },
    get isConnected() { var n = this; while (n.parentNode) n = n.parentNode; return n === doc; },
    appendChild: function (c) { return this.insertBefore(c, null); },
    insertBefore: function (c, ref) {
      if (c.nodeType === 11) { var ks = c.childNodes.slice(); for (var i = 0; i < ks.length; i++) this.insertBefore(ks[i], ref); return c; }
      if (c.parentNode) c.parentNode.removeChild(c);
      var at = ref ? this.childNodes.indexOf(ref) : -1;
      if (at < 0) this.childNodes.push(c); else this.childNodes.splice(at, 0, c);
      c.parentNode = this; dirty(); if (observers.length) mutated({ type: "childList", target: this, addedNodes: [c], removedNodes: [] });
      if (c.nodeType === 1 && (c.localName === "script" || c.childNodes.length) && this.isConnected) runAdded(c);
      return c;
    },
    removeChild: function (c) { var i = this.childNodes.indexOf(c); if (i >= 0) { this.childNodes.splice(i, 1); c.parentNode = null; dirty(); if (observers.length) mutated({ type: "childList", target: this, addedNodes: [], removedNodes: [c] }); } return c; },
    replaceChild: function (n, o) { this.insertBefore(n, o); return this.removeChild(o); },
    remove: function () { if (this.parentNode) this.parentNode.removeChild(this); },
    contains: function (n) { while (n) { if (n === this) return true; n = n.parentNode; } return false; },
    hasChildNodes: function () { return this.childNodes.length > 0; },
    get textContent() {
      if (this.nodeType === 3 || this.nodeType === 8) return this.data;
      var s = ""; for (var i = 0; i < this.childNodes.length; i++) { var c = this.childNodes[i]; if (c.nodeType !== 8) s += c.textContent; } return s;
    },
    set textContent(v) {
      if (this.nodeType === 3) { this.data = String(v); dirty(); if (observers.length) mutated({ type: "characterData", target: this }); return; }
      var gone = this.childNodes; this.childNodes = [];
      gone.forEach(function (c) { c.parentNode = null; });
      if (gone.length && observers.length) mutated({ type: "childList", target: this, addedNodes: [], removedNodes: gone });
      if (v !== "" && v != null) this.appendChild(new Text(String(v))); dirty();
    },
    addEventListener: function (t, fn, opt) { if (!fn) return; var L = this._ls || (this._ls = {}); (L[t] || (L[t] = [])).push({ fn: fn, once: !!(opt && opt.once), by: curScript }); if (PTR_EVENT.test(t)) wantsPtr = true; },
    removeEventListener: function (t, fn) { var L = this._ls && this._ls[t]; if (!L) return; for (var i = 0; i < L.length; i++) if (L[i].fn === fn) { L.splice(i, 1); return; } },
    dispatchEvent: function (ev) {
      ev.target = ev.target || this; var path = []; for (var n = this; n; n = n.parentNode) path.push(n); path.push(win);
      for (var i = 0; i < path.length && !ev._stop; i++) {
        var node = path[i]; ev.currentTarget = node; fire(node, ev);
        if (!ev.bubbles) break;
      }
      return !ev.defaultPrevented;
    }
  };
  function fire(node, ev) {
    var L = node._ls && node._ls[ev.type];
    if (L) { var ls = L.slice(); for (var i = 0; i < ls.length && !ev._now; i++) { if (ls[i].once) node.removeEventListener(ev.type, ls[i].fn); call(ls[i].fn, node, ev); } }
    var h = node["on" + ev.type];
    if (typeof h === "function") { if (call(h, node, ev) === false) ev.preventDefault(); }
    else if (node.nodeType === 1 && node.hasAttribute("on" + ev.type)) {
      var code = node.getAttribute("on" + ev.type);
      try { var f = new Function("event", code); if (f.call(node, ev) === false) ev.preventDefault(); } catch (e) { err("on" + ev.type, e); }
    }
  }
  function call(fn, self, ev) {
    try { return typeof fn === "function" ? fn.call(self, ev) : (fn && fn.handleEvent ? fn.handleEvent(ev) : undefined); } catch (e) { err(ev.type + " handler", e); }
  }

  function Text(s) { this.nodeType = 3; this.nodeName = "#text"; this.data = s; this.childNodes = []; this.parentNode = null; }
  Text.prototype = Object.create(Node.prototype);
  Object.defineProperty(Text.prototype, "nodeValue", { get: function () { return this.data; }, set: function (v) { this.data = String(v); dirty(); } });
  function Comment(s) { this.nodeType = 8; this.nodeName = "#comment"; this.data = s; this.childNodes = []; this.parentNode = null; }
  Comment.prototype = Object.create(Node.prototype);
  function Fragment() { this.nodeType = 11; this.nodeName = "#document-fragment"; this.childNodes = []; this.parentNode = null; }
  Fragment.prototype = Object.create(Node.prototype);

  function ClassList(el) { this.el = el; }
  ClassList.prototype = {
    _get: function () { return (this.el.getAttribute("class") || "").split(/\s+/).filter(Boolean); },
    _set: function (a) { this.el.setAttribute("class", a.join(" ")); },
    contains: function (c) { return this._get().indexOf(c) >= 0; },
    add: function () { var a = this._get(); for (var i = 0; i < arguments.length; i++) if (a.indexOf(arguments[i]) < 0) a.push(arguments[i]); this._set(a); },
    remove: function () { var rm = Array.prototype.slice.call(arguments); this._set(this._get().filter(function (x) { return rm.indexOf(x) < 0; })); },
    toggle: function (c, force) { var has = this.contains(c), want = force === undefined ? !has : !!force; if (want && !has) this.add(c); if (!want && has) this.remove(c); return want; },
    replace: function (a, b) { if (!this.contains(a)) return false; this._set(this._get().map(function (x) { return x === a ? b : x; })); return true; },
    get length() { return this._get().length; },
    item: function (i) { return this._get()[i] || null; },
    forEach: function (f) { this._get().forEach(f); },
    toString: function () { return this._get().join(" "); }
  };
  function camel(p) { return p.replace(/-([a-z])/g, function (m, c) { return c.toUpperCase(); }); }
  function kebab(p) { return p.replace(/[A-Z]/g, function (c) { return "-" + c.toLowerCase(); }); }
  function styleOf(el) {
    var read = function () {
      var o = {}; (el.getAttribute("style") || "").split(";").forEach(function (d) { var i = d.indexOf(":"); if (i > 0) o[d.slice(0, i).trim().toLowerCase()] = d.slice(i + 1).trim(); }); return o;
    };
    var write = function (o) { var s = Object.keys(o).filter(function (k) { return o[k] !== "" && o[k] != null; }).map(function (k) { return k + ": " + o[k]; }).join("; "); if (s) el.setAttribute("style", s); else el.removeAttribute("style"); };
    var api = {
      getPropertyValue: function (p) { return read()[p.toLowerCase()] || ""; },
      setProperty: function (p, v) { var o = read(); o[p.toLowerCase()] = v == null ? "" : String(v); write(o); },
      removeProperty: function (p) { var o = read(); delete o[p.toLowerCase()]; write(o); }
    };
    return new Proxy(api, {
      get: function (t, k) { if (k in t) return t[k]; if (k === "cssText") return el.getAttribute("style") || ""; if (typeof k !== "string") return undefined; return read()[kebab(k)] || ""; },
      set: function (t, k, v) { if (k === "cssText") { if (v) el.setAttribute("style", String(v)); else el.removeAttribute("style"); return true; } var o = read(); o[kebab(String(k))] = v == null ? "" : String(v); write(o); return true; }
    });
  }

  function Element(tag) { this.nodeType = 1; this.tagName = tag.toUpperCase(); this.localName = tag; this.nodeName = this.tagName; this.attrs = []; this.childNodes = []; this.parentNode = null; }
  Element.prototype = Object.create(Node.prototype);
  var EP = Element.prototype;
  EP.getAttribute = function (n) { n = n.toLowerCase(); for (var i = 0; i < this.attrs.length; i++) if (this.attrs[i][0] === n) return this.attrs[i][1]; return null; };
  EP.setAttribute = function (n, v) { n = n.toLowerCase(); v = String(v); for (var i = 0; i < this.attrs.length; i++) if (this.attrs[i][0] === n) { if (this.attrs[i][1] !== v) { var old = this.attrs[i][1]; this.attrs[i][1] = v; dirty(); if (observers.length) mutated({ type: "attributes", target: this, attributeName: n, oldValue: old }); } return; } this.attrs.push([n, v]); dirty(); if (observers.length) mutated({ type: "attributes", target: this, attributeName: n, oldValue: null }); };
  EP.removeAttribute = function (n) { n = n.toLowerCase(); for (var i = 0; i < this.attrs.length; i++) if (this.attrs[i][0] === n) { var old = this.attrs[i][1]; this.attrs.splice(i, 1); dirty(); if (observers.length) mutated({ type: "attributes", target: this, attributeName: n, oldValue: old }); return; } };
  EP.hasAttribute = function (n) { return this.getAttribute(n) !== null; };
  EP.toggleAttribute = function (n, f) { var has = this.hasAttribute(n), want = f === undefined ? !has : !!f; if (want) this.setAttribute(n, ""); else this.removeAttribute(n); return want; };
  Object.defineProperty(EP, "attributes", { get: function () { return this.attrs.map(function (a) { return { name: a[0], value: a[1] }; }); } });
  ["id", "name", "type", "href", "src", "title", "placeholder", "alt", "action", "method", "rel", "role", "accept", "for"].forEach(function (p) {
    Object.defineProperty(EP, p === "for" ? "htmlFor" : p, { get: function () { return this.getAttribute(p) || ""; }, set: function (v) { this.setAttribute(p, v); } });
  });
  ["disabled", "hidden", "required", "readonly", "multiple", "selected", "open"].forEach(function (p) {
    Object.defineProperty(EP, p === "readonly" ? "readOnly" : p, { get: function () { return this.hasAttribute(p); }, set: function (v) { this.toggleAttribute(p, !!v); } });
  });
  // the other attributes a script reads and writes as properties: without these a script's
  // range.min = "0.75" stayed on the object and never reached the page (a slider a script
  // builds kept the bounds 0 to 100)
  [["min"], ["max"], ["step"], ["pattern"], ["autocomplete"], ["target"], ["download"], ["lang"], ["dir"], ["media"], ["charset"], ["poster"], ["loading"], ["srcset"], ["sizes"],
   ["wrap"], ["scope"], ["enctype"], ["cite"], ["slot"], ["nonce"], ["integrity"], ["coords"], ["shape"], ["abbr"], ["kind"], ["srclang"], ["allow"], ["srcdoc"], ["hreflang"], ["ping"],
   ["autocapitalize"], ["inputmode", "inputMode"], ["enterkeyhint", "enterKeyHint"], ["crossorigin", "crossOrigin"], ["referrerpolicy", "referrerPolicy"], ["usemap", "useMap"],
   ["formaction", "formAction"], ["formmethod", "formMethod"], ["datetime", "dateTime"], ["accesskey", "accessKey"], ["http-equiv", "httpEquiv"]].forEach(function (pp) {
    var a = pp[0], p = pp[1] || pp[0];
    Object.defineProperty(EP, p, { configurable: true, get: function () { return this.getAttribute(a) || ""; }, set: function (v) { this.setAttribute(a, v == null ? "" : v); } });
  });
  [["autofocus"], ["async"], ["defer"], ["controls"], ["autoplay"], ["loop"], ["muted"], ["inert"], ["reversed"], ["novalidate", "noValidate"], ["formnovalidate", "formNoValidate"],
   ["allowfullscreen", "allowFullscreen"], ["playsinline", "playsInline"], ["ismap", "isMap"], ["nomodule", "noModule"]].forEach(function (pp) {
    var a = pp[0], p = pp[1] || pp[0];
    Object.defineProperty(EP, p, { configurable: true, get: function () { return this.hasAttribute(a); }, set: function (v) { this.toggleAttribute(a, !!v); } });
  });
  [["maxlength", "maxLength", -1], ["minlength", "minLength", -1], ["size", "size", 20], ["tabindex", "tabIndex", null]].forEach(function (pp) {
    var a = pp[0], p = pp[1], d = pp[2];
    Object.defineProperty(EP, p, { configurable: true,
      get: function () { var n = parseInt(this.getAttribute(a), 10); if (!isNaN(n)) return n; if (d !== null) return d; return /^(a|button|input|select|textarea|summary)$/.test(this.localName) ? 0 : -1; },
      set: function (v) { this.setAttribute(a, String(parseInt(v, 10) || 0)); } });
  });
  Object.defineProperty(EP, "className", { get: function () { return this.getAttribute("class") || ""; }, set: function (v) { this.setAttribute("class", v); } });
  Object.defineProperty(EP, "classList", { get: function () { return new ClassList(this); } });
  Object.defineProperty(EP, "style", { get: function () { return this._st || (this._st = styleOf(this)); }, set: function (v) { this.setAttribute("style", v); } });
  Object.defineProperty(EP, "dataset", { get: function () {
    var el = this;
    return new Proxy({}, {
      get: function (t, k) { return typeof k === "string" ? (el.getAttribute("data-" + kebab(k)) === null ? undefined : el.getAttribute("data-" + kebab(k))) : undefined; },
      set: function (t, k, v) { el.setAttribute("data-" + kebab(String(k)), v); return true; },
      deleteProperty: function (t, k) { el.removeAttribute("data-" + kebab(String(k))); return true; }
    });
  } });
  // a slider's (input type range) bounds and step as its attributes give them (0 to 100 in steps
  // of 1 unless they say otherwise; step "any": no steps), and a value made one of its own: a
  // number between them on a step, the middle when it has none (as a browser's)
  function rangeOf(el) {
    var mn = parseFloat(el.getAttribute("min")), mx = parseFloat(el.getAttribute("max")), st = el.getAttribute("step");
    if (isNaN(mn)) mn = 0; if (isNaN(mx)) mx = 100; if (mx < mn) mx = mn;
    var s = st === null || st === "" ? 1 : (String(st).toLowerCase() === "any" ? 0 : parseFloat(st));
    if (!(s > 0)) s = st !== null && String(st).toLowerCase() === "any" ? 0 : 1;
    return [mn, mx, s];
  }
  function decimals(n) { var t = String(n), i = t.indexOf("."); return i < 0 ? 0 : t.length - i - 1; }
  function rangeClean(el, v) {
    var r = rangeOf(el), n = parseFloat(v);
    if (isNaN(n)) n = r[0] + (r[1] - r[0]) / 2;
    n = Math.min(r[1], Math.max(r[0], n));
    if (r[2] > 0) { n = r[0] + Math.round((n - r[0]) / r[2]) * r[2]; if (n > r[1] + 1e-9) n -= r[2]; }
    return String(+n.toFixed(Math.min(10, Math.max(decimals(r[2]), decimals(r[0])))));
  }
  function isRange(el) { return el.localName === "input" && (el.getAttribute("type") || "").toLowerCase() === "range"; }
  Object.defineProperty(EP, "value", {
    get: function () {
      if (isRange(this)) return rangeClean(this, this._v !== undefined ? this._v : this.getAttribute("value"));
      if (this.localName === "textarea") return this._v !== undefined ? this._v : this.textContent;
      if (this.localName === "select") { var o = this.querySelectorAll("option"); for (var i = 0; i < o.length; i++) if (o[i].selected) return o[i].value; return o.length ? o[0].value : ""; }
      if (this.localName === "option") return this.hasAttribute("value") ? this.getAttribute("value") : this.textContent.trim();
      return this._v !== undefined ? this._v : (this.getAttribute("value") || "");
    },
    set: function (v) {
      v = v == null ? "" : String(v);
      if (this.localName === "select") { this.querySelectorAll("option").forEach(function (o) { o.selected = o.value === v; }); return; }
      if (isRange(this)) v = rangeClean(this, v);
      this._v = v; if (this.localName !== "textarea") this.setAttribute("value", v); else this.textContent = v;
    }
  });
  Object.defineProperty(EP, "checked", { get: function () { return this._c !== undefined ? this._c : this.hasAttribute("checked"); }, set: function (v) { this._c = !!v; this.toggleAttribute("checked", !!v); } });
  Object.defineProperty(EP, "selectedIndex", { get: function () { var o = this.querySelectorAll("option"); for (var i = 0; i < o.length; i++) if (o[i].selected) return i; return o.length ? 0 : -1; },
    set: function (n) { this.querySelectorAll("option").forEach(function (o, i) { o.selected = i === n; }); } });
  Object.defineProperty(EP, "options", { get: function () { return this.querySelectorAll("option"); } });
  Object.defineProperty(EP, "files", { get: function () { return this._files || []; } });
  // the field that has the keyboard, and whether a tap or a key is being handled right now
  var focused = null, gesture = false;
  function isTextField(el) { return !!el && el.nodeType === 1 && ((el.localName === "input" && !/^(checkbox|radio|submit|button|reset|file|image|hidden)$/i.test(el.getAttribute("type") || "")) || el.localName === "textarea"); }
  function setFocus(el) {
    if (el === focused) return;
    var was = focused; focused = null;
    if (was) {
      if (doc.activeElement === was) doc.activeElement = null;
      if (was.isConnected) { if (was.value !== was._v0) was.dispatchEvent(new Event("change", { bubbles: true })); was.dispatchEvent(new Event("blur")); was.dispatchEvent(new Event("focusout", { bubbles: true })); }
      dirty();
    }
    if (el) {
      focused = el; el._v0 = el.value; doc.activeElement = el;
      el.dispatchEvent(new Event("focus")); el.dispatchEvent(new Event("focusin", { bubbles: true }));
      dirty();
    }
  }
  function isFileInput(el) { return el.localName === "input" && (el.getAttribute("type") || "").toLowerCase() === "file"; }
  // a file input opens the engine's own chooser; what is chosen comes back through __h3_file
  function askFile(el) { if (!el._jid) { el._jid = String(nextId++); byJid[el._jid] = el; } out.pick = el._jid; }
  ["width", "height"].forEach(function (p) {
    // (a canvas's own size is its bitmap's, 300 by 150 when not given; setting it starts the bitmap anew)
    Object.defineProperty(EP, p, { configurable: true, get: function () { var v = parseInt(this.getAttribute(p), 10); return isNaN(v) ? (this.localName === "canvas" ? (p === "width" ? 300 : 150) : 0) : v; },
      set: function (v) { if (this.localName === "canvas") { this.setAttribute(p, String(Math.max(0, Math.floor(+v || 0)))); if (this._reset) this._reset(); } else this.setAttribute(p, String(v)); } });
  });
  // a canvas the page draws on: the drawing is not shown yet, but the script goes on
  function nothingCtx(canvas) {
    var grad = { addColorStop: function () {} };
    var base = { canvas: canvas, measureText: function (t) { return { width: String(t).length * 7 }; },
      createLinearGradient: function () { return grad; }, createRadialGradient: function () { return grad; }, createConicGradient: function () { return grad; }, createPattern: function () { return null; },
      getImageData: function (x, y, w, h) { return { width: w, height: h, data: new Uint8ClampedArray(Math.max(0, Math.min(w * h * 4, 4194304)) || 0) }; },
      createImageData: function (w, h) { return { width: w, height: h, data: new Uint8ClampedArray(Math.max(0, Math.min(w * h * 4, 4194304)) || 0) }; },
      getLineDash: function () { return []; }, isPointInPath: function () { return false; }, getTransform: function () { return { a: 1, b: 0, c: 0, d: 1, e: 0, f: 0 }; } };
    return new Proxy(base, { get: function (t, k) { if (k in t) return t[k]; if (typeof k !== "string") return undefined; return (t[k] = function () {}); }, set: function (t, k, v) { t[k] = v; return true; } });
  }
  // ---- a canvas's 2D context. What the page draws is recorded as commands for the engine's game
  // frame, which keeps the picture (as a browser keeps a canvas's bitmap) and paints them onto it:
  //   R x y w h rrggbbaa   a filled rectangle          C x y w h   cleared
  //   P rrggbbaa 1 n x y ..  a filled polygon          T x y px rrggbbaa align base weight text
  //   O rrggbbaa width closed n x y ..  an outline (a stroked line)
  //   Q L|R x0 y0 r0 x1 y1 r1 k (offset rrggbbaa)*k 1 n x y ..  a polygon filled with a gradient
  //     (L along the line from x0 y0 to x1 y1; R between the circle r0 about x0 y0 and r1 about x1 y1)
  //   W w h                the canvas was given a new size
  // Paths are flattened here (arcs and curves into short lines), strokes become thin polygons,
  // and the current transform is applied, so the painter needs nothing but those four shapes.
  var canvases = [], cvDirty = false, stateNo = 0;
  // a canvas of the page has a 3D context
  var glLive = false;
  // the script running now (its address; "(the page)" for one written in the page): a listener keeps who added it
  var curScript = "";
  var NAMED = { black: "000000", white: "ffffff", red: "ff0000", green: "008000", blue: "0000ff", yellow: "ffff00", orange: "ffa500", purple: "800080", gray: "808080", grey: "808080", silver: "c0c0c0", cyan: "00ffff", aqua: "00ffff", magenta: "ff00ff", fuchsia: "ff00ff", lime: "00ff00", navy: "000080", teal: "008080", maroon: "800000", olive: "808000", pink: "ffc0cb", brown: "a52a2a", gold: "ffd700" };
  function hex2(v) { v = Math.max(0, Math.min(255, Math.round(v) || 0)); return (v < 16 ? "0" : "") + v.toString(16); }
  function colorOf(v, ga) {
    if (v && typeof v === "object") v = v._c || "#000";
    var t = String(v == null ? "#000" : v).trim().toLowerCase(), r = 0, g = 0, b = 0, a = 1, m, q;
    if (t[0] === "#") {
      var h = t.slice(1);
      if (h.length === 3 || h.length === 4) h = h.split("").map(function (c) { return c + c; }).join("");
      r = parseInt(h.slice(0, 2), 16); g = parseInt(h.slice(2, 4), 16); b = parseInt(h.slice(4, 6), 16);
      if (h.length >= 8) a = parseInt(h.slice(6, 8), 16) / 255;
    } else if ((m = /^rgba?\(([^)]*)\)/.exec(t))) {
      q = m[1].split(/[\s,\/]+/).filter(Boolean);
      r = q[0] && q[0].slice(-1) === "%" ? parseFloat(q[0]) * 2.55 : parseFloat(q[0]);
      g = q[1] && q[1].slice(-1) === "%" ? parseFloat(q[1]) * 2.55 : parseFloat(q[1]);
      b = q[2] && q[2].slice(-1) === "%" ? parseFloat(q[2]) * 2.55 : parseFloat(q[2]);
      if (q.length > 3) a = q[3].slice(-1) === "%" ? parseFloat(q[3]) / 100 : parseFloat(q[3]);
    } else if ((m = /^hsla?\(([^)]*)\)/.exec(t))) {
      q = m[1].split(/[\s,\/]+/).filter(Boolean);
      var hh = ((parseFloat(q[0]) % 360) + 360) % 360 / 60, ss = Math.max(0, Math.min(1, parseFloat(q[1]) / 100)), ll = Math.max(0, Math.min(1, parseFloat(q[2]) / 100));
      var ch = (1 - Math.abs(2 * ll - 1)) * ss, xx = ch * (1 - Math.abs(hh % 2 - 1)), m0 = ll - ch / 2;
      var rgb = hh < 1 ? [ch, xx, 0] : hh < 2 ? [xx, ch, 0] : hh < 3 ? [0, ch, xx] : hh < 4 ? [0, xx, ch] : hh < 5 ? [xx, 0, ch] : [ch, 0, xx];
      r = (rgb[0] + m0) * 255; g = (rgb[1] + m0) * 255; b = (rgb[2] + m0) * 255;
      if (q.length > 3) a = q[3].slice(-1) === "%" ? parseFloat(q[3]) / 100 : parseFloat(q[3]);
    } else if (t === "transparent") { a = 0; }
    else if (NAMED[t]) { r = parseInt(NAMED[t].slice(0, 2), 16); g = parseInt(NAMED[t].slice(2, 4), 16); b = parseInt(NAMED[t].slice(4, 6), 16); }
    a = Math.max(0, Math.min(1, isNaN(a) ? 1 : a)) * ga;
    return hex2(r) + hex2(g) + hex2(b) + hex2(a * 255);
  }
  function cvNum(x) { x = Math.round(x * 100) / 100; return isFinite(x) ? String(x) : "0"; }
  function gradient(kind, a) {
    return { _g: kind, _a: a, _s: [], _c: null, addColorStop: function (o, c) { o = +o; if (!(o >= 0 && o <= 1)) return; this._s.push([o, c]); if (this._c == null) this._c = c; } };
  }
  function canvasSize(cv, which) { var v = parseInt(cv.getAttribute(which), 10); return v > 0 ? v : (which === "width" ? 300 : 150); }
  function ctx2d(canvas) {
    var base = nothingCtx(canvas);
    var st = { fill: "#000", stroke: "#000", lw: 1, font: "10px sans-serif", align: "start", base: "alphabetic", ga: 1, m: [1, 0, 0, 1, 0, 0] };
    var stack = [], path = [], cur = null;
    function emit(line) {
      if (canvas._mute) return;
      var q = canvas._pend || (canvas._pend = []);
      q.push(line); if (q.length > 20000) q.splice(0, 10000);
      cvDirty = true; if (canvases.indexOf(canvas) < 0) canvases.push(canvas);
    }
    function tx(x, y) { var m = st.m; return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]; }
    function flat() { return Math.abs(st.m[1]) < 1e-9 && Math.abs(st.m[2]) < 1e-9; }
    function scl() { var m = st.m; return Math.sqrt(Math.abs(m[0] * m[3] - m[1] * m[2])) || 1; }
    function poly(pts, col) {
      if (pts.length < 3) return;
      var line = "P " + col + " 1 " + pts.length;
      for (var i = 0; i < pts.length; i++) line += " " + cvNum(pts[i][0]) + " " + cvNum(pts[i][1]);
      emit(line);
    }
    // a fill style that is a gradient with two stops or more, as the start of a Q command (its
    // line or circles carried through the transform in force, as a fill is); null for a colour
    function gradOf(fill) {
      if (!fill || typeof fill !== "object" || !fill._g || fill._s.length < 2) return null;
      var a = fill._a, p0 = tx(a[0], a[1]), p1 = tx(a[3], a[4]), k = scl();
      var stops = fill._s.map(function (q, i) { return [q[0], i, q[1]]; }).sort(function (u, v) { return u[0] - v[0] || u[1] - v[1]; });
      var line = "Q " + fill._g + " " + cvNum(p0[0]) + " " + cvNum(p0[1]) + " " + cvNum(a[2] * k) + " " + cvNum(p1[0]) + " " + cvNum(p1[1]) + " " + cvNum(a[5] * k) + " " + stops.length;
      for (var i = 0; i < stops.length; i++) line += " " + cvNum(stops[i][0]) + " " + colorOf(stops[i][2], st.ga);
      return line;
    }
    function gradPoly(g, pts) {
      if (pts.length < 3) return;
      var line = g + " 1 " + pts.length;
      for (var i = 0; i < pts.length; i++) line += " " + cvNum(pts[i][0]) + " " + cvNum(pts[i][1]);
      emit(line);
    }
    function box(x, y, w, h, col) { if (w < 0) { x += w; w = -w; } if (h < 0) { y += h; h = -h; } if (w > 0 && h > 0) emit("R " + cvNum(x) + " " + cvNum(y) + " " + cvNum(w) + " " + cvNum(h) + " " + col); }
    function strokePts(pts, closed) { // one command for the whole line: O colour width closed n x y ..
      if (pts.length < 2) return;
      var line = "O " + colorOf(st.stroke, st.ga) + " " + cvNum(Math.max(1, st.lw * scl())) + " " + (closed ? 1 : 0) + " " + pts.length;
      for (var i = 0; i < pts.length; i++) line += " " + cvNum(pts[i][0]) + " " + cvNum(pts[i][1]);
      emit(line);
    }
    function whole(x, y, w, h) { return x <= 0 && y <= 0 && x + w >= canvas.width && y + h >= canvas.height; }
    function rectEdges(x, y, w, h) { // an upright rectangle's outline as four bars
      var p = tx(x, y), q = tx(x + w, y + h), x0 = Math.min(p[0], q[0]), y0 = Math.min(p[1], q[1]), ww = Math.abs(q[0] - p[0]), hh = Math.abs(q[1] - p[1]);
      var t = Math.max(1, st.lw * scl()), hf = t / 2, col = colorOf(st.stroke, st.ga);
      box(x0 - hf, y0 - hf, ww + t, t, col); box(x0 - hf, y0 + hh - hf, ww + t, t, col);
      box(x0 - hf, y0 + hf, t, hh - t, col); box(x0 + ww - hf, y0 + hf, t, hh - t, col);
    }
    function start(x, y) { cur = [tx(x, y)]; path.push(cur); }
    function to(x, y) { if (!cur) start(x, y); else cur.push(tx(x, y)); }
    function arcPts(x, y, rx, ry, rot, a0, a1, ccw) {
      var d = a1 - a0, TWO = Math.PI * 2;
      if (!ccw) { if (d >= TWO) d = TWO; else { d = d % TWO; if (d < 0) d += TWO; } }
      else { if (d <= -TWO) d = -TWO; else { d = d % TWO; if (d > 0) d -= TWO; } }
      var n = Math.max(6, Math.min(48, Math.ceil(Math.abs(d) * Math.max(rx, ry) * scl() / 5))), pts = [], cr = Math.cos(rot), sr = Math.sin(rot);
      for (var i = 0; i <= n; i++) { var t = a0 + d * i / n, px = Math.cos(t) * rx, py = Math.sin(t) * ry; pts.push([x + px * cr - py * sr, y + px * sr + py * cr]); }
      return pts;
    }
    function addArc(pts) { for (var i = 0; i < pts.length; i++) to(pts[i][0], pts[i][1]); }
    function fontPx() { var m = /(\d+(?:\.\d+)?)px/.exec(st.font); return m ? parseFloat(m[1]) : 10; }
    function text(t, x, y, colour) {
      t = String(t).replace(/\s*\n\s*/g, " "); if (!t.trim()) return;
      var p = tx(x, y), f = st.font.toLowerCase();
      var weight = /\bbold\b|\b[6-9]00\b/.test(f) ? "bold" : /mono|courier|consol/.test(f) ? "mono" : "normal";
      var al = st.align === "start" ? "left" : st.align === "end" ? "right" : st.align;
      emit("T " + cvNum(p[0]) + " " + cvNum(p[1]) + " " + cvNum(fontPx() * Math.abs(st.m[3] || 1)) + " " + colorOf(colour, st.ga) + " " + al + " " + st.base + " " + weight + " " + t);
    }
    var api = {
      save: function () { stack.push({ fill: st.fill, stroke: st.stroke, lw: st.lw, font: st.font, align: st.align, base: st.base, ga: st.ga, m: st.m.slice() }); },
      restore: function () { var p = stack.pop(); if (p) st = p; },
      translate: function (a, b) { var m = st.m; m[4] += m[0] * a + m[2] * b; m[5] += m[1] * a + m[3] * b; },
      scale: function (a, b) { var m = st.m; m[0] *= a; m[1] *= a; m[2] *= b; m[3] *= b; },
      rotate: function (t) { var m = st.m, c = Math.cos(t), s2 = Math.sin(t), a = m[0], b = m[1]; m[0] = a * c + m[2] * s2; m[1] = b * c + m[3] * s2; m[2] = m[2] * c - a * s2; m[3] = m[3] * c - b * s2; },
      transform: function (a, b, c, d, e, f) { var m = st.m; st.m = [m[0] * a + m[2] * b, m[1] * a + m[3] * b, m[0] * c + m[2] * d, m[1] * c + m[3] * d, m[0] * e + m[2] * f + m[4], m[1] * e + m[3] * f + m[5]]; },
      setTransform: function (a, b, c, d, e, f) { if (a && typeof a === "object") st.m = [a.a, a.b, a.c, a.d, a.e, a.f]; else st.m = [a, b, c, d, e, f].map(function (v, i) { return typeof v === "number" ? v : (i === 0 || i === 3 ? 1 : 0); }); },
      resetTransform: function () { st.m = [1, 0, 0, 1, 0, 0]; },
      getTransform: function () { var m = st.m; return { a: m[0], b: m[1], c: m[2], d: m[3], e: m[4], f: m[5] }; },
      beginPath: function () { path = []; cur = null; },
      moveTo: function (x, y) { start(x, y); },
      lineTo: function (x, y) { to(x, y); },
      closePath: function () { if (cur && cur.length > 1) { cur._closed = true; var p0 = cur[0]; cur = [p0.slice()]; path.push(cur); } },
      rect: function (x, y, w, h) { start(x, y); to(x + w, y); to(x + w, y + h); to(x, y + h); cur._closed = true; if (flat()) cur._rect = [x, y, w, h]; var p0 = cur[0]; cur = [p0.slice()]; path.push(cur); },
      roundRect: function (x, y, w, h, r) {
        r = Math.max(0, Math.min(Array.isArray(r) ? (+r[0] || 0) : (+r || 0), Math.abs(w) / 2, Math.abs(h) / 2)); cur = null;
        if (r <= 0) { api.rect(x, y, w, h); return; }
        var H = Math.PI / 2;
        addArc(arcPts(x + w - r, y + r, r, r, 0, -H, 0, false)); addArc(arcPts(x + w - r, y + h - r, r, r, 0, 0, H, false));
        addArc(arcPts(x + r, y + h - r, r, r, 0, H, 2 * H, false)); addArc(arcPts(x + r, y + r, r, r, 0, 2 * H, 3 * H, false));
        cur._closed = true; var p0 = cur[0]; cur = [p0.slice()]; path.push(cur);
      },
      arc: function (x, y, r, a0, a1, ccw) { addArc(arcPts(x, y, r, r, 0, a0, a1, !!ccw)); },
      ellipse: function (x, y, rx, ry, rot, a0, a1, ccw) { addArc(arcPts(x, y, rx, ry, rot || 0, a0, a1, !!ccw)); },
      arcTo: function (x1, y1) { to(x1, y1); },
      quadraticCurveTo: function (cx, cy, x, y) { if (!cur) start(cx, cy); var p0 = cur[cur.length - 1], c = tx(cx, cy), p1 = tx(x, y); for (var i = 1; i <= 10; i++) { var t = i / 10, u = 1 - t; cur.push([u * u * p0[0] + 2 * u * t * c[0] + t * t * p1[0], u * u * p0[1] + 2 * u * t * c[1] + t * t * p1[1]]); } },
      bezierCurveTo: function (ax, ay, bx, by, x, y) { if (!cur) start(ax, ay); var p0 = cur[cur.length - 1], a = tx(ax, ay), b = tx(bx, by), p1 = tx(x, y); for (var i = 1; i <= 12; i++) { var t = i / 12, u = 1 - t; cur.push([u * u * u * p0[0] + 3 * u * u * t * a[0] + 3 * u * t * t * b[0] + t * t * t * p1[0], u * u * u * p0[1] + 3 * u * u * t * a[1] + 3 * u * t * t * b[1] + t * t * t * p1[1]]); } },
      fill: function () {
        var g = gradOf(st.fill);
        if (g) { path.forEach(function (sub) { gradPoly(g, sub); }); return; }
        var col = colorOf(st.fill, st.ga); path.forEach(function (sub) { if (sub._rect) { var r = sub._rect, p = tx(r[0], r[1]), q = tx(r[0] + r[2], r[1] + r[3]); box(p[0], p[1], q[0] - p[0], q[1] - p[1], col); } else poly(sub, col); }); },
      stroke: function () { path.forEach(function (sub) { if (sub.length < 2) return; if (sub._rect) rectEdges(sub._rect[0], sub._rect[1], sub._rect[2], sub._rect[3]); else strokePts(sub, !!sub._closed); }); },
      clip: function () {},
      fillRect: function (x, y, w, h) {
        var g = gradOf(st.fill);
        if (g) { gradPoly(g, [tx(x, y), tx(x + w, y), tx(x + w, y + h), tx(x, y + h)]); return; }
        var col = colorOf(st.fill, st.ga);
        if (flat()) {
          var p = tx(x, y), q = tx(x + w, y + h);
          // a solid fill of the whole canvas: what was drawn before it this turn is under it
          if (col.slice(6) === "ff" && whole(Math.min(p[0], q[0]), Math.min(p[1], q[1]), Math.abs(q[0] - p[0]), Math.abs(q[1] - p[1])) && canvas._pend) canvas._pend.length = 0;
          box(p[0], p[1], q[0] - p[0], q[1] - p[1], col);
        }
        else poly([tx(x, y), tx(x + w, y), tx(x + w, y + h), tx(x, y + h)], col);
      },
      clearRect: function (x, y, w, h) { if (!flat()) return; var p = tx(x, y), q = tx(x + w, y + h); if (whole(Math.min(p[0], q[0]), Math.min(p[1], q[1]), Math.abs(q[0] - p[0]), Math.abs(q[1] - p[1])) && canvas._pend) canvas._pend.length = 0; emit("C " + cvNum(Math.min(p[0], q[0])) + " " + cvNum(Math.min(p[1], q[1])) + " " + cvNum(Math.abs(q[0] - p[0])) + " " + cvNum(Math.abs(q[1] - p[1]))); },
      strokeRect: function (x, y, w, h) { if (flat()) rectEdges(x, y, w, h); else strokePts([tx(x, y), tx(x + w, y), tx(x + w, y + h), tx(x, y + h)], true); },
      fillText: function (t, x, y) { text(t, x, y, st.fill); },
      strokeText: function (t, x, y) { text(t, x, y, st.stroke); },
      measureText: function (t) { var f = st.font.toLowerCase(), w = String(t).length * fontPx() * (/mono|courier|consol/.test(f) ? 0.6 : 0.55); return { width: w, actualBoundingBoxLeft: 0, actualBoundingBoxRight: w, actualBoundingBoxAscent: fontPx() * 0.8, actualBoundingBoxDescent: fontPx() * 0.2 }; },
      // (a gradient with one stop, an outline or a text in a gradient, a gradient round a point:
      // the first colour)
      createLinearGradient: function (x0, y0, x1, y1) { return gradient("L", [+x0 || 0, +y0 || 0, 0, +x1 || 0, +y1 || 0, 0]); },
      createRadialGradient: function (x0, y0, r0, x1, y1, r1) { return gradient("R", [+x0 || 0, +y0 || 0, Math.max(0, +r0 || 0), +x1 || 0, +y1 || 0, Math.max(0, +r1 || 0)]); },
      createConicGradient: function () { return gradient("", [0, 0, 0, 0, 0, 0]); },
      drawImage: function () {}, putImageData: function () {}, setLineDash: function () {}
    };
    Object.keys(api).forEach(function (k) { base[k] = api[k]; });
    [["fillStyle", "fill"], ["strokeStyle", "stroke"], ["lineWidth", "lw"], ["font", "font"], ["textAlign", "align"], ["textBaseline", "base"], ["globalAlpha", "ga"]].forEach(function (pr) {
      Object.defineProperty(base, pr[0], { get: function () { return st[pr[1]]; }, set: function (v) {
        if (pr[1] === "lw" || pr[1] === "ga") { v = +v; if (!isFinite(v) || v < 0) return; }
        else if (pr[1] === "font" || pr[1] === "align" || pr[1] === "base") v = String(v);
        st[pr[1]] = v; }, enumerable: true, configurable: true });
    });
    canvas._reset = function () { st.m = [1, 0, 0, 1, 0, 0]; stack = []; path = []; cur = null; emit("W " + canvas.width + " " + canvas.height); };
    return new Proxy(base, { get: function (t, k) { if (k in t) return t[k]; if (typeof k !== "string") return undefined; return (t[k] = function () {}); }, set: function (t, k, v) { t[k] = v; return true; } });
  }
  // ---------------------------------------------------------------- the 3D canvas (WebGL)
  // A page's WebGL context (2 and 1). Nothing is drawn here: every call that changes what is
  // drawn is written down as a line, and the engine plays the lines (client/src/gl.rs: its
  // own shader compiler and rasteriser, no graphics processor). What a page asks back
  // (locations, limits, status) is answered from what its calls so far imply. The names and
  // numbers are WebGL's own.
  var GLK = {};
  "DEPTH_BUFFER_BIT:100,STENCIL_BUFFER_BIT:400,COLOR_BUFFER_BIT:4000,POINTS:0,LINES:1,LINE_LOOP:2,LINE_STRIP:3,TRIANGLES:4,TRIANGLE_STRIP:5,TRIANGLE_FAN:6,ZERO:0,ONE:1,SRC_COLOR:300,ONE_MINUS_SRC_COLOR:301,SRC_ALPHA:302,ONE_MINUS_SRC_ALPHA:303,DST_ALPHA:304,ONE_MINUS_DST_ALPHA:305,DST_COLOR:306,ONE_MINUS_DST_COLOR:307,SRC_ALPHA_SATURATE:308,FUNC_ADD:8006,BLEND_EQUATION:8009,BLEND_EQUATION_RGB:8009,BLEND_EQUATION_ALPHA:883d,FUNC_SUBTRACT:800a,FUNC_REVERSE_SUBTRACT:800b,BLEND_DST_RGB:80c8,BLEND_SRC_RGB:80c9,BLEND_DST_ALPHA:80ca,BLEND_SRC_ALPHA:80cb,CONSTANT_COLOR:8001,ONE_MINUS_CONSTANT_COLOR:8002,CONSTANT_ALPHA:8003,ONE_MINUS_CONSTANT_ALPHA:8004,BLEND_COLOR:8005,ARRAY_BUFFER:8892,ELEMENT_ARRAY_BUFFER:8893,ARRAY_BUFFER_BINDING:8894,ELEMENT_ARRAY_BUFFER_BINDING:8895,STREAM_DRAW:88e0,STATIC_DRAW:88e4,DYNAMIC_DRAW:88e8,BUFFER_SIZE:8764,BUFFER_USAGE:8765,CURRENT_VERTEX_ATTRIB:8626,FRONT:404,BACK:405,FRONT_AND_BACK:408,TEXTURE_2D:de1,CULL_FACE:b44,BLEND:be2,DITHER:bd0,STENCIL_TEST:b90,DEPTH_TEST:b71,SCISSOR_TEST:c11,POLYGON_OFFSET_FILL:8037,SAMPLE_ALPHA_TO_COVERAGE:809e,SAMPLE_COVERAGE:80a0,NO_ERROR:0,INVALID_ENUM:500,INVALID_VALUE:501,INVALID_OPERATION:502,OUT_OF_MEMORY:505,CW:900,CCW:901,LINE_WIDTH:b21,ALIASED_POINT_SIZE_RANGE:846d,ALIASED_LINE_WIDTH_RANGE:846e,CULL_FACE_MODE:b45,FRONT_FACE:b46,DEPTH_RANGE:b70,DEPTH_WRITEMASK:b72,DEPTH_CLEAR_VALUE:b73,DEPTH_FUNC:b74,STENCIL_CLEAR_VALUE:b91,STENCIL_FUNC:b92,STENCIL_FAIL:b94,STENCIL_PASS_DEPTH_FAIL:b95,STENCIL_PASS_DEPTH_PASS:b96,STENCIL_REF:b97,STENCIL_VALUE_MASK:b93,STENCIL_WRITEMASK:b98,STENCIL_BACK_FUNC:8800,STENCIL_BACK_FAIL:8801,STENCIL_BACK_PASS_DEPTH_FAIL:8802,STENCIL_BACK_PASS_DEPTH_PASS:8803,STENCIL_BACK_REF:8ca3,STENCIL_BACK_VALUE_MASK:8ca4,STENCIL_BACK_WRITEMASK:8ca5,VIEWPORT:ba2,SCISSOR_BOX:c10,COLOR_CLEAR_VALUE:c22,COLOR_WRITEMASK:c23,UNPACK_ALIGNMENT:cf5,PACK_ALIGNMENT:d05,MAX_TEXTURE_SIZE:d33,MAX_VIEWPORT_DIMS:d3a,SUBPIXEL_BITS:d50,RED_BITS:d52,GREEN_BITS:d53,BLUE_BITS:d54,ALPHA_BITS:d55,DEPTH_BITS:d56,STENCIL_BITS:d57,POLYGON_OFFSET_UNITS:2a00,POLYGON_OFFSET_FACTOR:8038,TEXTURE_BINDING_2D:8069,SAMPLE_BUFFERS:80a8,SAMPLES:80a9,SAMPLE_COVERAGE_VALUE:80aa,SAMPLE_COVERAGE_INVERT:80ab,COMPRESSED_TEXTURE_FORMATS:86a3,DONT_CARE:1100,FASTEST:1101,NICEST:1102,GENERATE_MIPMAP_HINT:8192,BYTE:1400,UNSIGNED_BYTE:1401,SHORT:1402,UNSIGNED_SHORT:1403,INT:1404,UNSIGNED_INT:1405,FLOAT:1406,DEPTH_COMPONENT:1902,ALPHA:1906,RGB:1907,RGBA:1908,LUMINANCE:1909,LUMINANCE_ALPHA:190a,UNSIGNED_SHORT_4_4_4_4:8033,UNSIGNED_SHORT_5_5_5_1:8034,UNSIGNED_SHORT_5_6_5:8363,FRAGMENT_SHADER:8b30,VERTEX_SHADER:8b31,MAX_VERTEX_ATTRIBS:8869,MAX_VERTEX_UNIFORM_VECTORS:8dfb,MAX_VARYING_VECTORS:8dfc,MAX_COMBINED_TEXTURE_IMAGE_UNITS:8b4d,MAX_VERTEX_TEXTURE_IMAGE_UNITS:8b4c,MAX_TEXTURE_IMAGE_UNITS:8872,MAX_FRAGMENT_UNIFORM_VECTORS:8dfd,SHADER_TYPE:8b4f,DELETE_STATUS:8b80,LINK_STATUS:8b82,VALIDATE_STATUS:8b83,ATTACHED_SHADERS:8b85,ACTIVE_UNIFORMS:8b86,ACTIVE_ATTRIBUTES:8b89,SHADING_LANGUAGE_VERSION:8b8c,CURRENT_PROGRAM:8b8d,NEVER:200,LESS:201,EQUAL:202,LEQUAL:203,GREATER:204,NOTEQUAL:205,GEQUAL:206,ALWAYS:207,KEEP:1e00,REPLACE:1e01,INCR:1e02,DECR:1e03,INVERT:150a,INCR_WRAP:8507,DECR_WRAP:8508,VENDOR:1f00,RENDERER:1f01,VERSION:1f02,NEAREST:2600,LINEAR:2601,NEAREST_MIPMAP_NEAREST:2700,LINEAR_MIPMAP_NEAREST:2701,NEAREST_MIPMAP_LINEAR:2702,LINEAR_MIPMAP_LINEAR:2703,TEXTURE_MAG_FILTER:2800,TEXTURE_MIN_FILTER:2801,TEXTURE_WRAP_S:2802,TEXTURE_WRAP_T:2803,TEXTURE:1702,TEXTURE_CUBE_MAP:8513,TEXTURE_BINDING_CUBE_MAP:8514,TEXTURE_CUBE_MAP_POSITIVE_X:8515,TEXTURE_CUBE_MAP_NEGATIVE_X:8516,TEXTURE_CUBE_MAP_POSITIVE_Y:8517,TEXTURE_CUBE_MAP_NEGATIVE_Y:8518,TEXTURE_CUBE_MAP_POSITIVE_Z:8519,TEXTURE_CUBE_MAP_NEGATIVE_Z:851a,MAX_CUBE_MAP_TEXTURE_SIZE:851c,TEXTURE0:84c0,TEXTURE1:84c1,TEXTURE2:84c2,TEXTURE3:84c3,TEXTURE4:84c4,TEXTURE5:84c5,TEXTURE6:84c6,TEXTURE7:84c7,TEXTURE8:84c8,TEXTURE9:84c9,TEXTURE10:84ca,TEXTURE11:84cb,TEXTURE12:84cc,TEXTURE13:84cd,TEXTURE14:84ce,TEXTURE15:84cf,TEXTURE16:84d0,TEXTURE17:84d1,TEXTURE18:84d2,TEXTURE19:84d3,TEXTURE20:84d4,TEXTURE21:84d5,TEXTURE22:84d6,TEXTURE23:84d7,TEXTURE24:84d8,TEXTURE25:84d9,TEXTURE26:84da,TEXTURE27:84db,TEXTURE28:84dc,TEXTURE29:84dd,TEXTURE30:84de,TEXTURE31:84df,ACTIVE_TEXTURE:84e0,REPEAT:2901,CLAMP_TO_EDGE:812f,MIRRORED_REPEAT:8370,FLOAT_VEC2:8b50,FLOAT_VEC3:8b51,FLOAT_VEC4:8b52,INT_VEC2:8b53,INT_VEC3:8b54,INT_VEC4:8b55,BOOL:8b56,BOOL_VEC2:8b57,BOOL_VEC3:8b58,BOOL_VEC4:8b59,FLOAT_MAT2:8b5a,FLOAT_MAT3:8b5b,FLOAT_MAT4:8b5c,SAMPLER_2D:8b5e,SAMPLER_CUBE:8b60,VERTEX_ATTRIB_ARRAY_ENABLED:8622,VERTEX_ATTRIB_ARRAY_SIZE:8623,VERTEX_ATTRIB_ARRAY_STRIDE:8624,VERTEX_ATTRIB_ARRAY_TYPE:8625,VERTEX_ATTRIB_ARRAY_NORMALIZED:886a,VERTEX_ATTRIB_ARRAY_POINTER:8645,VERTEX_ATTRIB_ARRAY_BUFFER_BINDING:889f,IMPLEMENTATION_COLOR_READ_TYPE:8b9a,IMPLEMENTATION_COLOR_READ_FORMAT:8b9b,COMPILE_STATUS:8b81,LOW_FLOAT:8df0,MEDIUM_FLOAT:8df1,HIGH_FLOAT:8df2,LOW_INT:8df3,MEDIUM_INT:8df4,HIGH_INT:8df5,FRAMEBUFFER:8d40,RENDERBUFFER:8d41,RGBA4:8056,RGB5_A1:8057,RGB565:8d62,DEPTH_COMPONENT16:81a5,STENCIL_INDEX8:8d48,DEPTH_STENCIL:84f9,RENDERBUFFER_WIDTH:8d42,RENDERBUFFER_HEIGHT:8d43,RENDERBUFFER_INTERNAL_FORMAT:8d44,RENDERBUFFER_RED_SIZE:8d50,RENDERBUFFER_GREEN_SIZE:8d51,RENDERBUFFER_BLUE_SIZE:8d52,RENDERBUFFER_ALPHA_SIZE:8d53,RENDERBUFFER_DEPTH_SIZE:8d54,RENDERBUFFER_STENCIL_SIZE:8d55,FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE:8cd0,FRAMEBUFFER_ATTACHMENT_OBJECT_NAME:8cd1,FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL:8cd2,FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE:8cd3,COLOR_ATTACHMENT0:8ce0,DEPTH_ATTACHMENT:8d00,STENCIL_ATTACHMENT:8d20,DEPTH_STENCIL_ATTACHMENT:821a,NONE:0,FRAMEBUFFER_COMPLETE:8cd5,FRAMEBUFFER_INCOMPLETE_ATTACHMENT:8cd6,FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT:8cd7,FRAMEBUFFER_INCOMPLETE_DIMENSIONS:8cd9,FRAMEBUFFER_UNSUPPORTED:8cdd,FRAMEBUFFER_BINDING:8ca6,RENDERBUFFER_BINDING:8ca7,MAX_RENDERBUFFER_SIZE:84e8,INVALID_FRAMEBUFFER_OPERATION:506,UNPACK_FLIP_Y_WEBGL:9240,UNPACK_PREMULTIPLY_ALPHA_WEBGL:9241,CONTEXT_LOST_WEBGL:9242,UNPACK_COLORSPACE_CONVERSION_WEBGL:9243,BROWSER_DEFAULT_WEBGL:9244,READ_BUFFER:c02,UNPACK_ROW_LENGTH:cf2,UNPACK_SKIP_ROWS:cf3,UNPACK_SKIP_PIXELS:cf4,PACK_ROW_LENGTH:d02,PACK_SKIP_ROWS:d03,PACK_SKIP_PIXELS:d04,COLOR:1800,DEPTH:1801,STENCIL:1802,RED:1903,RGB8:8051,RGBA8:8058,RGB10_A2:8059,TEXTURE_BINDING_3D:806a,UNPACK_SKIP_IMAGES:806d,UNPACK_IMAGE_HEIGHT:806e,TEXTURE_3D:806f,TEXTURE_WRAP_R:8072,MAX_3D_TEXTURE_SIZE:8073,UNSIGNED_INT_2_10_10_10_REV:8368,MAX_ELEMENTS_VERTICES:80e8,MAX_ELEMENTS_INDICES:80e9,TEXTURE_MIN_LOD:813a,TEXTURE_MAX_LOD:813b,TEXTURE_BASE_LEVEL:813c,TEXTURE_MAX_LEVEL:813d,MIN:8007,MAX:8008,DEPTH_COMPONENT24:81a6,MAX_TEXTURE_LOD_BIAS:84fd,TEXTURE_COMPARE_MODE:884c,TEXTURE_COMPARE_FUNC:884d,CURRENT_QUERY:8865,QUERY_RESULT:8866,QUERY_RESULT_AVAILABLE:8867,STREAM_READ:88e1,STREAM_COPY:88e2,STATIC_READ:88e5,STATIC_COPY:88e6,DYNAMIC_READ:88e9,DYNAMIC_COPY:88ea,MAX_DRAW_BUFFERS:8824,DRAW_BUFFER0:8825,DRAW_BUFFER1:8826,DRAW_BUFFER2:8827,DRAW_BUFFER3:8828,DRAW_BUFFER4:8829,DRAW_BUFFER5:882a,DRAW_BUFFER6:882b,DRAW_BUFFER7:882c,DRAW_BUFFER8:882d,DRAW_BUFFER9:882e,DRAW_BUFFER10:882f,DRAW_BUFFER11:8830,DRAW_BUFFER12:8831,DRAW_BUFFER13:8832,DRAW_BUFFER14:8833,DRAW_BUFFER15:8834,MAX_FRAGMENT_UNIFORM_COMPONENTS:8b49,MAX_VERTEX_UNIFORM_COMPONENTS:8b4a,SAMPLER_3D:8b5f,SAMPLER_2D_SHADOW:8b62,FRAGMENT_SHADER_DERIVATIVE_HINT:8b8b,PIXEL_PACK_BUFFER:88eb,PIXEL_UNPACK_BUFFER:88ec,PIXEL_PACK_BUFFER_BINDING:88ed,PIXEL_UNPACK_BUFFER_BINDING:88ef,SRGB:8c40,SRGB8:8c41,SRGB8_ALPHA8:8c43,COMPARE_REF_TO_TEXTURE:884e,RGBA32F:8814,RGB32F:8815,RGBA16F:881a,RGB16F:881b,VERTEX_ATTRIB_ARRAY_INTEGER:88fd,MAX_ARRAY_TEXTURE_LAYERS:88ff,MIN_PROGRAM_TEXEL_OFFSET:8904,MAX_PROGRAM_TEXEL_OFFSET:8905,MAX_VARYING_COMPONENTS:8b4b,TEXTURE_2D_ARRAY:8c1a,TEXTURE_BINDING_2D_ARRAY:8c1d,R11F_G11F_B10F:8c3a,UNSIGNED_INT_10F_11F_11F_REV:8c3b,RGB9_E5:8c3d,UNSIGNED_INT_5_9_9_9_REV:8c3e,TRANSFORM_FEEDBACK_BUFFER_MODE:8c7f,MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS:8c80,TRANSFORM_FEEDBACK_VARYINGS:8c83,TRANSFORM_FEEDBACK_BUFFER_START:8c84,TRANSFORM_FEEDBACK_BUFFER_SIZE:8c85,TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN:8c88,RASTERIZER_DISCARD:8c89,MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS:8c8a,MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS:8c8b,INTERLEAVED_ATTRIBS:8c8c,SEPARATE_ATTRIBS:8c8d,TRANSFORM_FEEDBACK_BUFFER:8c8e,TRANSFORM_FEEDBACK_BUFFER_BINDING:8c8f,RGBA32UI:8d70,RGB32UI:8d71,RGBA16UI:8d76,RGB16UI:8d77,RGBA8UI:8d7c,RGB8UI:8d7d,RGBA32I:8d82,RGB32I:8d83,RGBA16I:8d88,RGB16I:8d89,RGBA8I:8d8e,RGB8I:8d8f,RED_INTEGER:8d94,RGB_INTEGER:8d98,RGBA_INTEGER:8d99,SAMPLER_2D_ARRAY:8dc1,SAMPLER_2D_ARRAY_SHADOW:8dc4,SAMPLER_CUBE_SHADOW:8dc5,UNSIGNED_INT_VEC2:8dc6,UNSIGNED_INT_VEC3:8dc7,UNSIGNED_INT_VEC4:8dc8,INT_SAMPLER_2D:8dca,INT_SAMPLER_3D:8dcb,INT_SAMPLER_CUBE:8dcc,INT_SAMPLER_2D_ARRAY:8dcf,UNSIGNED_INT_SAMPLER_2D:8dd2,UNSIGNED_INT_SAMPLER_3D:8dd3,UNSIGNED_INT_SAMPLER_CUBE:8dd4,UNSIGNED_INT_SAMPLER_2D_ARRAY:8dd7,DEPTH_COMPONENT32F:8cac,DEPTH32F_STENCIL8:8cad,FLOAT_32_UNSIGNED_INT_24_8_REV:8dad,FRAMEBUFFER_ATTACHMENT_COLOR_ENCODING:8210,FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE:8211,FRAMEBUFFER_ATTACHMENT_RED_SIZE:8212,FRAMEBUFFER_ATTACHMENT_GREEN_SIZE:8213,FRAMEBUFFER_ATTACHMENT_BLUE_SIZE:8214,FRAMEBUFFER_ATTACHMENT_ALPHA_SIZE:8215,FRAMEBUFFER_ATTACHMENT_DEPTH_SIZE:8216,FRAMEBUFFER_ATTACHMENT_STENCIL_SIZE:8217,FRAMEBUFFER_DEFAULT:8218,UNSIGNED_INT_24_8:84fa,DEPTH24_STENCIL8:88f0,UNSIGNED_NORMALIZED:8c17,DRAW_FRAMEBUFFER_BINDING:8ca6,READ_FRAMEBUFFER:8ca8,DRAW_FRAMEBUFFER:8ca9,READ_FRAMEBUFFER_BINDING:8caa,RENDERBUFFER_SAMPLES:8cab,FRAMEBUFFER_ATTACHMENT_TEXTURE_LAYER:8cd4,MAX_COLOR_ATTACHMENTS:8cdf,COLOR_ATTACHMENT1:8ce1,COLOR_ATTACHMENT2:8ce2,COLOR_ATTACHMENT3:8ce3,COLOR_ATTACHMENT4:8ce4,COLOR_ATTACHMENT5:8ce5,COLOR_ATTACHMENT6:8ce6,COLOR_ATTACHMENT7:8ce7,COLOR_ATTACHMENT8:8ce8,COLOR_ATTACHMENT9:8ce9,COLOR_ATTACHMENT10:8cea,COLOR_ATTACHMENT11:8ceb,COLOR_ATTACHMENT12:8cec,COLOR_ATTACHMENT13:8ced,COLOR_ATTACHMENT14:8cee,COLOR_ATTACHMENT15:8cef,FRAMEBUFFER_INCOMPLETE_MULTISAMPLE:8d56,MAX_SAMPLES:8d57,HALF_FLOAT:140b,RG:8227,RG_INTEGER:8228,R8:8229,RG8:822b,R16F:822d,R32F:822e,RG16F:822f,RG32F:8230,R8I:8231,R8UI:8232,R16I:8233,R16UI:8234,R32I:8235,R32UI:8236,RG8I:8237,RG8UI:8238,RG16I:8239,RG16UI:823a,RG32I:823b,RG32UI:823c,VERTEX_ARRAY_BINDING:85b5,R8_SNORM:8f94,RG8_SNORM:8f95,RGB8_SNORM:8f96,RGBA8_SNORM:8f97,SIGNED_NORMALIZED:8f9c,COPY_READ_BUFFER:8f36,COPY_WRITE_BUFFER:8f37,COPY_READ_BUFFER_BINDING:8f36,COPY_WRITE_BUFFER_BINDING:8f37,UNIFORM_BUFFER:8a11,UNIFORM_BUFFER_BINDING:8a28,UNIFORM_BUFFER_START:8a29,UNIFORM_BUFFER_SIZE:8a2a,MAX_VERTEX_UNIFORM_BLOCKS:8a2b,MAX_FRAGMENT_UNIFORM_BLOCKS:8a2d,MAX_COMBINED_UNIFORM_BLOCKS:8a2e,MAX_UNIFORM_BUFFER_BINDINGS:8a2f,MAX_UNIFORM_BLOCK_SIZE:8a30,MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS:8a31,MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS:8a33,UNIFORM_BUFFER_OFFSET_ALIGNMENT:8a34,ACTIVE_UNIFORM_BLOCKS:8a36,UNIFORM_TYPE:8a37,UNIFORM_SIZE:8a38,UNIFORM_BLOCK_INDEX:8a3a,UNIFORM_OFFSET:8a3b,UNIFORM_ARRAY_STRIDE:8a3c,UNIFORM_MATRIX_STRIDE:8a3d,UNIFORM_IS_ROW_MAJOR:8a3e,UNIFORM_BLOCK_BINDING:8a3f,UNIFORM_BLOCK_DATA_SIZE:8a40,UNIFORM_BLOCK_ACTIVE_UNIFORMS:8a42,UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES:8a43,UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER:8a44,UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER:8a46,INVALID_INDEX:ffffffff,MAX_VERTEX_OUTPUT_COMPONENTS:9122,MAX_FRAGMENT_INPUT_COMPONENTS:9125,MAX_SERVER_WAIT_TIMEOUT:9111,OBJECT_TYPE:9112,SYNC_CONDITION:9113,SYNC_STATUS:9114,SYNC_FLAGS:9115,SYNC_FENCE:9116,SYNC_GPU_COMMANDS_COMPLETE:9117,UNSIGNALED:9118,SIGNALED:9119,ALREADY_SIGNALED:911a,TIMEOUT_EXPIRED:911b,CONDITION_SATISFIED:911c,WAIT_FAILED:911d,SYNC_FLUSH_COMMANDS_BIT:1,VERTEX_ATTRIB_ARRAY_DIVISOR:88fe,ANY_SAMPLES_PASSED:8c2f,ANY_SAMPLES_PASSED_CONSERVATIVE:8d6a,SAMPLER_BINDING:8919,RGB10_A2UI:906f,INT_2_10_10_10_REV:8d9f,TRANSFORM_FEEDBACK:8e22,TRANSFORM_FEEDBACK_PAUSED:8e23,TRANSFORM_FEEDBACK_ACTIVE:8e24,TRANSFORM_FEEDBACK_BINDING:8e25,TEXTURE_IMMUTABLE_FORMAT:912f,MAX_ELEMENT_INDEX:8d6b,TEXTURE_IMMUTABLE_LEVELS:82df,TIMEOUT_IGNORED:-1,MAX_CLIENT_WAIT_TIMEOUT_WEBGL:9247".split(",").forEach(function (kv) { var i = kv.indexOf(":"); GLK[kv.slice(0, i)] = parseInt(kv.slice(i + 1), 16); });
  var GL_FNS = "activeTexture,attachShader,beginQuery,beginTransformFeedback,bindAttribLocation,bindBufferBase,bindBufferRange,bindRenderbuffer,bindSampler,bindTransformFeedback,bindVertexArray,blendColor,blendEquation,blendEquationSeparate,blendFunc,blendFuncSeparate,blitFramebuffer,bufferData,bufferSubData,checkFramebufferStatus,clientWaitSync,compileShader,compressedTexImage2D,compressedTexImage3D,compressedTexSubImage2D,compressedTexSubImage3D,copyBufferSubData,copyTexImage2D,copyTexSubImage2D,copyTexSubImage3D,createBuffer,createFramebuffer,createProgram,createQuery,createRenderbuffer,createSampler,createShader,createTexture,createTransformFeedback,createVertexArray,cullFace,deleteBuffer,deleteFramebuffer,deleteProgram,deleteQuery,deleteRenderbuffer,deleteSampler,deleteShader,deleteSync,deleteTexture,deleteTransformFeedback,deleteVertexArray,depthFunc,depthMask,depthRange,detachShader,disable,drawArraysInstanced,drawElementsInstanced,drawRangeElements,enable,endQuery,endTransformFeedback,fenceSync,finish,flush,framebufferRenderbuffer,framebufferTexture2D,framebufferTextureLayer,frontFace,generateMipmap,getActiveAttrib,getActiveUniform,getActiveUniformBlockName,getActiveUniformBlockParameter,getActiveUniforms,getAttachedShaders,getAttribLocation,getBufferParameter,getBufferSubData,getContextAttributes,getError,getExtension,getFragDataLocation,getFramebufferAttachmentParameter,getIndexedParameter,getInternalformatParameter,getParameter,getProgramInfoLog,getProgramParameter,getQuery,getQueryParameter,getRenderbufferParameter,getSamplerParameter,getShaderInfoLog,getShaderParameter,getShaderPrecisionFormat,getShaderSource,getSupportedExtensions,getSyncParameter,getTexParameter,getTransformFeedbackVarying,getUniform,getUniformBlockIndex,getUniformIndices,getUniformLocation,getVertexAttrib,getVertexAttribOffset,hint,invalidateFramebuffer,invalidateSubFramebuffer,isBuffer,isContextLost,isEnabled,isFramebuffer,isProgram,isQuery,isRenderbuffer,isSampler,isShader,isSync,isTexture,isTransformFeedback,isVertexArray,lineWidth,linkProgram,pauseTransformFeedback,pixelStorei,polygonOffset,readBuffer,readPixels,renderbufferStorage,renderbufferStorageMultisample,resumeTransformFeedback,sampleCoverage,samplerParameterf,samplerParameteri,shaderSource,stencilFunc,stencilFuncSeparate,stencilMask,stencilMaskSeparate,stencilOp,stencilOpSeparate,texImage2D,texImage3D,texParameterf,texParameteri,texStorage2D,texStorage3D,texSubImage2D,texSubImage3D,transformFeedbackVaryings,uniform1ui,uniform2ui,uniform3ui,uniform4ui,uniformBlockBinding,useProgram,validateProgram,vertexAttribDivisor,vertexAttribI4i,vertexAttribI4ui,vertexAttribIPointer,waitSync,bindBuffer,bindFramebuffer,bindTexture,clear,clearBufferfi,clearBufferfv,clearBufferiv,clearBufferuiv,clearColor,clearDepth,clearStencil,colorMask,disableVertexAttribArray,drawArrays,drawBuffers,drawElements,enableVertexAttribArray,scissor,uniform1f,uniform1fv,uniform1i,uniform1iv,uniform1uiv,uniform2f,uniform2fv,uniform2i,uniform2iv,uniform2uiv,uniform3f,uniform3fv,uniform3i,uniform3iv,uniform3uiv,uniform4f,uniform4fv,uniform4i,uniform4iv,uniform4uiv,uniformMatrix2fv,uniformMatrix2x3fv,uniformMatrix2x4fv,uniformMatrix3fv,uniformMatrix3x2fv,uniformMatrix3x4fv,uniformMatrix4fv,uniformMatrix4x2fv,uniformMatrix4x3fv,vertexAttrib1f,vertexAttrib1fv,vertexAttrib2f,vertexAttrib2fv,vertexAttrib3f,vertexAttrib3fv,vertexAttrib4f,vertexAttrib4fv,vertexAttribI4iv,vertexAttribI4uiv,vertexAttribPointer,viewport,drawingBufferStorage".split(",");
  var HEX2 = []; for (var hx = 0; hx < 256; hx++) HEX2.push((hx < 16 ? "0" : "") + hx.toString(16));
  function hexOf(u8) {
    var n = u8.length, out = [], i = 0;
    while (i < n) { var end = Math.min(n, i + 4096), parts = new Array(end - i); for (var j = i; j < end; j++) parts[j - i] = HEX2[u8[j]]; out.push(parts.join("")); i = end; }
    return out.join("");
  }
  // the bytes of what a page hands over: a buffer, a view of one (from an element offset, for a length), a plain list of numbers (as floats)
  function glBytes(d, off, len) {
    off = off || 0;
    if (d instanceof ArrayBuffer) return new Uint8Array(d, off, len === undefined ? d.byteLength - off : len);
    if (ArrayBuffer.isView(d)) { var bpe = d.BYTES_PER_ELEMENT || 1; return new Uint8Array(d.buffer, d.byteOffset + off * bpe, len ? len * bpe : d.byteLength - off * bpe); }
    if (Array.isArray(d)) return new Uint8Array(new Float32Array(d).buffer);
    return new Uint8Array(0);
  }
  function glNum(x) { x = +x; return x === x ? (isFinite(x) ? String(x) : (x > 0 ? "inf" : "-inf")) : "nan"; }
  function glList(a, from, count) { // numbers of a list or typed array as text
    var out = [], n = a.length; from = from || 0; if (count) n = Math.min(n, from + count);
    for (var i = from; i < n; i++) out.push(glNum(a[i]));
    return out.join(" ");
  }
  // a shader's declarations outside its functions: what it is given and its uniforms
  function glDecls(src) {
    src = String(src == null ? "" : src).replace(/\/\*[\s\S]*?\*\//g, " ").replace(/\/\/[^\n]*/g, " ").replace(/^[ \t]*#[^\n]*$/gm, " ");
    var out = [], depth = 0, start = 0;
    for (var i = 0; i < src.length; i++) {
      var ch = src[i];
      if (ch === "{") depth++;
      else if (ch === "}") { depth--; if (depth === 0) start = i + 1; }
      else if (ch === ";" && depth === 0) {
        var st = src.slice(start, i).trim(); start = i + 1;
        var m = /^(?:layout\s*\(\s*location\s*=\s*(\d+)\s*\)\s*)?(?:(?:flat|smooth|centroid|invariant|highp|mediump|lowp)\s+)*(in|attribute|uniform)\s+(?:(?:highp|mediump|lowp)\s+)?(\w+)\s+([\s\S]+)$/.exec(st);
        if (!m) continue;
        var names = m[4].split(",").map(function (n) { var a = /^\s*(\w+)\s*(?:\[\s*(\d+)\s*\])?/.exec(n); return a ? { name: a[1], size: a[2] ? +a[2] : 1 } : null; }).filter(Boolean);
        out.push({ q: m[2] === "uniform" ? "uniform" : "in", loc: m[1] === undefined ? null : +m[1], type: m[3], names: names });
      }
    }
    return out;
  }
  var GL_TYPES = { float: 0x1406, vec2: 0x8B50, vec3: 0x8B51, vec4: 0x8B52, int: 0x1404, ivec2: 0x8B53, ivec3: 0x8B54, ivec4: 0x8B55, uint: 0x1405, uvec2: 0x8DC6, uvec3: 0x8DC7, uvec4: 0x8DC8, bool: 0x8B56, bvec2: 0x8B57, bvec3: 0x8B58, bvec4: 0x8B59,
    mat2: 0x8B5A, mat3: 0x8B5B, mat4: 0x8B5C, sampler2D: 0x8B5E, samplerCube: 0x8B60, sampler3D: 0x8B5F, sampler2DArray: 0x8DC1, sampler2DShadow: 0x8B62 };
  function GLObj(kind) { this._k = kind; }
  ["WebGLShader", "WebGLProgram", "WebGLBuffer", "WebGLTexture", "WebGLFramebuffer", "WebGLRenderbuffer", "WebGLUniformLocation", "WebGLVertexArrayObject", "WebGLSampler", "WebGLQuery", "WebGLSync", "WebGLTransformFeedback", "WebGLActiveInfo", "WebGLShaderPrecisionFormat"].forEach(function (n) {
    if (!G[n]) G[n] = function () { throw new TypeError("Illegal constructor"); };
  });
  function GL1() { throw new TypeError("Illegal constructor"); }
  function GL2() { throw new TypeError("Illegal constructor"); }
  Object.keys(GLK).forEach(function (k) { GL2[k] = GL2.prototype[k] = GLK[k]; GL1[k] = GL1.prototype[k] = GLK[k]; });
  if (!G.WebGLRenderingContext) G.WebGLRenderingContext = GL1;
  if (!G.WebGL2RenderingContext) G.WebGL2RenderingContext = GL2;
  function ctxgl(canvas, kind, attrs) {
    var two = kind === "webgl2"; attrs = attrs || {};
    var at = { alpha: attrs.alpha !== false, antialias: attrs.antialias !== false, depth: attrs.depth !== false, desynchronized: false, failIfMajorPerformanceCaveat: false, powerPreference: attrs.powerPreference || "default",
      premultipliedAlpha: attrs.premultipliedAlpha !== false, preserveDrawingBuffer: !!attrs.preserveDrawingBuffer, stencil: !!attrs.stencil, xrCompatible: false };
    var nextId = 1, said = {}, caps = {}, texUnits = {}, flipY = false;
    var S = { prog: null, ab: null, eab: null, vao: null, unit: 0, fb: null, rb: null, viewport: [0, 0, canvas.width, canvas.height], scissor: [0, 0, canvas.width, canvas.height], clear: [0, 0, 0, 0],
      blend: [1, 0, 1, 0], beq: [0x8006, 0x8006], depthFunc: 0x201, depthMask: true, cull: 0x405, front: 0x901, colorMask: [true, true, true, true], lineWidth: 1, depthRange: [0, 1], clearDepth: 1 };
    function emit(line) { var q = canvas._pend || (canvas._pend = []); q.push(line); cvDirty = true; if (canvases.indexOf(canvas) < 0) canvases.push(canvas); }
    function no(name) { if (!said[name]) { said[name] = 1; emit("x " + encodeURIComponent(name)); } }
    function id(o) { return o && o._id ? o._id : 0; }
    function make(kind) { var o = new GLObj(kind); o._id = nextId++; return o; }
    function b01(v) { return v ? 1 : 0; }
    canvas._gl = true; glLive = true;
    canvas._reset = function () { emit("sz " + canvas.width + " " + canvas.height); };
    emit("ctx " + canvas.width + " " + canvas.height + " " + b01(at.alpha) + " " + b01(at.depth) + " " + b01(at.stencil) + " " + b01(at.antialias) + " " + b01(at.premultipliedAlpha) + " " + b01(at.preserveDrawingBuffer) + " " + (two ? 2 : 1));
    var gl = Object.create(two ? GL2.prototype : GL1.prototype);
    gl.canvas = canvas;
    Object.defineProperty(gl, "drawingBufferWidth", { get: function () { return canvas.width; }, enumerable: true });
    Object.defineProperty(gl, "drawingBufferHeight", { get: function () { return canvas.height; }, enumerable: true });
    gl.drawingBufferColorSpace = "srgb"; gl.unpackColorSpace = "srgb";
    // ---- shaders and programs
    gl.createShader = function (type) { var s = make("shader"); s._t = type; s._src = ""; return s; };
    gl.shaderSource = function (s, src) { if (s) s._src = String(src); };
    gl.compileShader = function (s) { if (!s) return; s._done = true; emit("ss " + s._id + " " + (s._t === 0x8B31 ? "v" : "f") + " " + encodeURIComponent(s._src)); };
    gl.getShaderParameter = function (s, p) { if (!s) return null; return p === 0x8B81 ? !!s._done : p === 0x8B4F ? s._t : p === 0x8B80 ? !!s._del : null; };
    gl.getShaderInfoLog = function () { return ""; };
    gl.getShaderSource = function (s) { return s ? s._src : null; };
    gl.deleteShader = function (s) { if (s && !s._del) { s._del = true; } };
    gl.isShader = function (s) { return !!(s && s._k === "shader" && !s._del); };
    gl.createProgram = function () { var p = make("program"); p._vs = null; p._fs = null; p._binds = {}; p._locs = {}; p._attr = {}; p._uni = []; p._ain = []; return p; };
    gl.attachShader = function (p, s) { if (!p || !s) return; if (s._t === 0x8B31) p._vs = s; else p._fs = s; };
    gl.detachShader = function () {};
    gl.getAttachedShaders = function (p) { return p ? [p._vs, p._fs].filter(Boolean) : []; };
    gl.bindAttribLocation = function (p, i, name) { if (p) p._binds[String(name)] = i >>> 0; };
    gl.linkProgram = function (p) {
      if (!p) return;
      p._linked = !!(p._vs && p._fs && p._vs._done && p._fs._done); p._locs = {}; p._attr = {}; p._uni = []; p._ain = [];
      if (!p._linked) return;
      // where each vertex input sits: where its layout says, else where the page bound it,
      // else the first places free, in the order they are declared
      var dv = glDecls(p._vs._src), df = glDecls(p._fs._src), taken = {}, pend = [];
      dv.forEach(function (d) { if (d.q !== "in") return; d.names.forEach(function (n) {
        var cols = d.type === "mat2" ? 2 : d.type === "mat3" ? 3 : d.type === "mat4" ? 4 : 1, loc = d.loc != null ? d.loc : (p._binds[n.name] != null ? p._binds[n.name] : null);
        p._ain.push({ name: n.name, type: GL_TYPES[d.type] || 0x1406, size: 1 });
        if (loc == null) pend.push([n.name, cols]); else { p._attr[n.name] = loc; for (var c = 0; c < cols; c++) taken[loc + c] = 1; }
      }); });
      pend.forEach(function (pn) { var k = 0; for (;;) { var free = true; for (var c = 0; c < pn[1]; c++) if (taken[k + c]) free = false; if (free) break; k++; } p._attr[pn[0]] = k; for (var c2 = 0; c2 < pn[1]; c2++) taken[k + c2] = 1; });
      var seen = {};
      dv.concat(df).forEach(function (d) { if (d.q !== "uniform") return; d.names.forEach(function (n) { if (!seen[n.name]) { seen[n.name] = 1; p._uni.push({ name: n.size > 1 ? n.name + "[0]" : n.name, root: n.name, type: GL_TYPES[d.type] || 0, size: n.size }); } }); });
      var names = Object.keys(p._attr);
      emit("lp " + p._id + " " + p._vs._id + " " + p._fs._id + " " + names.length + names.map(function (n) { return " " + encodeURIComponent(n) + " " + p._attr[n]; }).join(""));
    };
    gl.getProgramParameter = function (p, q) { if (!p) return null; return q === 0x8B82 ? !!p._linked : q === 0x8B83 ? true : q === 0x8B80 ? !!p._del : q === 0x8B85 ? (p._vs ? 1 : 0) + (p._fs ? 1 : 0) : q === 0x8B86 ? p._uni.length : q === 0x8B89 ? p._ain.length : null; };
    gl.getProgramInfoLog = function () { return ""; };
    gl.validateProgram = function () {};
    gl.useProgram = function (p) { S.prog = p || null; emit("up " + id(p)); };
    gl.deleteProgram = function (p) { if (p && !p._del) { p._del = true; emit("dp " + p._id); } };
    gl.isProgram = function (p) { return !!(p && p._k === "program" && !p._del); };
    gl.getAttribLocation = function (p, name) { return p && p._attr[name] != null ? p._attr[name] : -1; };
    gl.getActiveAttrib = function (p, i) { var a = p && p._ain[i]; return a ? { name: a.name, type: a.type, size: a.size } : null; };
    gl.getActiveUniform = function (p, i) { var u = p && p._uni[i]; return u ? { name: u.name, type: u.type, size: u.size } : null; };
    gl.getUniformLocation = function (p, name) {
      if (!p || !p._linked) return null; name = String(name);
      if (p._locs[name] !== undefined) return p._locs[name];
      var root = /^\w+/.exec(name), ok = false;
      if (root) { ok = p._uni.some(function (u) { return u.root === root[0]; }) || new RegExp("\\buniform\\b[\\s\\S]*\\b" + root[0] + "\\b").test(p._vs._src + "\n" + p._fs._src); }
      var loc = null;
      if (ok) { loc = make("uniform"); loc._p = p; emit("ul " + loc._id + " " + p._id + " " + encodeURIComponent(name)); }
      return (p._locs[name] = loc);
    };
    gl.getUniform = function () { return null; };
    function uni(loc, kind, n, list, from, count) { if (loc && loc._id) emit("u " + loc._id + " " + kind + " " + n + " " + glList(list, from, count)); }
    [["f", "f"], ["i", "i"], ["ui", "u"]].forEach(function (kk) {
      for (var n = 1; n <= 4; n++) (function (n) {
        gl["uniform" + n + kk[0]] = function (loc) { uni(loc, kk[1], n, Array.prototype.slice.call(arguments, 1, 1 + n).map(Number)); };
        gl["uniform" + n + kk[0] + "v"] = function (loc, v, off, len) { if (v && v.length !== undefined) uni(loc, kk[1], n, v, off, len); };
      })(n);
    });
    [["2", 4], ["3", 9], ["4", 16], ["2x3", 6], ["3x2", 6], ["2x4", 8], ["4x2", 8], ["3x4", 12], ["4x3", 12]].forEach(function (d) {
      gl["uniformMatrix" + d[0] + "fv"] = function (loc, transpose, v, off, len) { if (loc && loc._id && v && v.length !== undefined) emit("um " + loc._id + " " + (transpose ? "t" : "f") + " " + d[1] + " " + glList(v, off, len)); };
    });
    // ---- buffers and vertex arrays
    gl.createBuffer = function () { var b = make("buffer"); b._len = 0; return b; };
    gl.bindBuffer = function (target, b) {
      if (target === 0x8892) S.ab = b || null;
      else if (target === 0x8893) { S.eab = b || null; if (S.vao) S.vao._eab = b || null; emit("eb " + id(b)); }
      else { S["b" + target] = b || null; }
    };
    function boundBuf(target) { return target === 0x8892 ? S.ab : target === 0x8893 ? S.eab : S["b" + target]; }
    gl.bufferData = function (target, data, usage, off, len) {
      var b = boundBuf(target); if (!b) return;
      if (data == null || typeof data === "number") { b._len = Math.max(0, +data || 0); emit("bz " + b._id + " " + target + " " + (usage | 0) + " " + b._len); return; }
      var u8 = glBytes(data, off, len); b._len = u8.length;
      emit("bd " + b._id + " " + target + " " + (usage | 0) + " " + hexOf(u8));
    };
    gl.bufferSubData = function (target, dst, data, off, len) { var b = boundBuf(target); if (!b || data == null) return; emit("bs " + b._id + " " + (dst | 0) + " " + hexOf(glBytes(data, off, len))); };
    gl.deleteBuffer = function (b) { if (b && !b._del) { b._del = true; emit("db " + b._id); } };
    gl.isBuffer = function (b) { return !!(b && b._k === "buffer" && !b._del); };
    gl.getBufferParameter = function (target, p) { var b = boundBuf(target); return b ? (p === 0x8764 ? b._len : 0x88E4) : null; };
    gl.createVertexArray = function () { return make("vao"); };
    gl.bindVertexArray = function (v) { S.vao = v || null; S.eab = v ? (v._eab || null) : (S.eab0 || null); emit("va " + id(v)); };
    gl.deleteVertexArray = function (v) { if (v && !v._del) { v._del = true; emit("dv " + v._id); } };
    gl.isVertexArray = function (v) { return !!(v && v._k === "vao" && !v._del); };
    gl.enableVertexAttribArray = function (i) { emit("ea " + (i >>> 0) + " 1"); };
    gl.disableVertexAttribArray = function (i) { emit("ea " + (i >>> 0) + " 0"); };
    gl.vertexAttribPointer = function (i, size, type, norm, stride, offset) { emit("vp " + (i >>> 0) + " " + id(S.ab) + " " + (size | 0) + " " + (type | 0) + " " + b01(norm) + " " + (stride | 0) + " " + (offset | 0) + " 0"); };
    gl.vertexAttribIPointer = function (i, size, type, stride, offset) { emit("vp " + (i >>> 0) + " " + id(S.ab) + " " + (size | 0) + " " + (type | 0) + " 0 " + (stride | 0) + " " + (offset | 0) + " 1"); };
    gl.vertexAttribDivisor = function (i, d) { emit("vd " + (i >>> 0) + " " + (d >>> 0)); };
    function vattr(i, x, y, z, w) { emit("v4 " + (i >>> 0) + " " + glNum(x || 0) + " " + glNum(y || 0) + " " + glNum(z || 0) + " " + glNum(w === undefined ? 1 : w)); }
    gl.vertexAttrib1f = function (i, x) { vattr(i, x); }; gl.vertexAttrib2f = function (i, x, y) { vattr(i, x, y); };
    gl.vertexAttrib3f = function (i, x, y, z) { vattr(i, x, y, z); }; gl.vertexAttrib4f = function (i, x, y, z, w) { vattr(i, x, y, z, w); };
    ["1", "2", "3", "4"].forEach(function (n) { gl["vertexAttrib" + n + "fv"] = function (i, v) { vattr(i, v[0], v[1], v[2], v[3]); }; });
    gl.vertexAttribI4i = gl.vertexAttribI4ui = function (i, x, y, z, w) { vattr(i, x, y, z, w); };
    gl.getVertexAttrib = function () { return null; }; gl.getVertexAttribOffset = function () { return 0; };
    // ---- state
    gl.enable = function (c) { caps[c] = true; emit("en " + (c | 0) + " 1"); };
    gl.disable = function (c) { caps[c] = false; emit("en " + (c | 0) + " 0"); };
    gl.isEnabled = function (c) { return c === 0xBD0 ? caps[c] !== false : !!caps[c]; };
    gl.blendFunc = function (s, d) { S.blend = [s, d, s, d]; emit("bf " + s + " " + d + " " + s + " " + d); };
    gl.blendFuncSeparate = function (s, d, sa, da) { S.blend = [s, d, sa, da]; emit("bf " + s + " " + d + " " + sa + " " + da); };
    gl.blendEquation = function (e) { S.beq = [e, e]; emit("be " + e + " " + e); };
    gl.blendEquationSeparate = function (e, a) { S.beq = [e, a]; emit("be " + e + " " + a); };
    gl.blendColor = function (r, g, b, a) { emit("bc " + glNum(r) + " " + glNum(g) + " " + glNum(b) + " " + glNum(a)); };
    gl.clearColor = function (r, g, b, a) { S.clear = [+r, +g, +b, +a]; emit("cc " + glNum(r) + " " + glNum(g) + " " + glNum(b) + " " + glNum(a)); };
    gl.clearDepth = function (d) { S.clearDepth = +d; emit("cd " + glNum(d)); };
    gl.clearStencil = function () {};
    gl.clear = function (mask) { canvas._gldrew = true; emit("cl " + (mask | 0)); };
    gl.viewport = function (x, y, w, h) { S.viewport = [x | 0, y | 0, w | 0, h | 0]; emit("vw " + (x | 0) + " " + (y | 0) + " " + (w | 0) + " " + (h | 0)); };
    gl.scissor = function (x, y, w, h) { S.scissor = [x | 0, y | 0, w | 0, h | 0]; emit("sc " + (x | 0) + " " + (y | 0) + " " + (w | 0) + " " + (h | 0)); };
    gl.depthMask = function (f) { S.depthMask = !!f; emit("dm " + b01(f)); };
    gl.depthFunc = function (f) { S.depthFunc = f; emit("dfn " + (f | 0)); };
    gl.depthRange = function (n, f) { S.depthRange = [+n, +f]; emit("dr " + glNum(n) + " " + glNum(f)); };
    gl.colorMask = function (r, g, b, a) { S.colorMask = [!!r, !!g, !!b, !!a]; emit("cm " + b01(r) + " " + b01(g) + " " + b01(b) + " " + b01(a)); };
    gl.cullFace = function (m) { S.cull = m; emit("cf " + (m | 0)); };
    gl.frontFace = function (m) { S.front = m; emit("ff " + (m | 0)); };
    gl.lineWidth = function (w) { S.lineWidth = +w; };
    gl.polygonOffset = function () {}; gl.hint = function () {}; gl.sampleCoverage = function () {}; gl.flush = function () {}; gl.finish = function () {};
    ["stencilFunc", "stencilFuncSeparate", "stencilMask", "stencilMaskSeparate", "stencilOp", "stencilOpSeparate"].forEach(function (n) { gl[n] = function () { no(n); }; });
    gl.pixelStorei = function (p, v) { if (p === 0x9240) flipY = !!v; };
    // ---- drawing
    gl.drawArrays = function (mode, first, count) { canvas._gldrew = true; emit("da " + (mode | 0) + " " + (first | 0) + " " + (count | 0) + " 1"); };
    gl.drawElements = function (mode, count, type, offset) { canvas._gldrew = true; emit("de " + (mode | 0) + " " + (count | 0) + " " + (type | 0) + " " + (offset | 0) + " 1"); };
    gl.drawArraysInstanced = function (mode, first, count, n) { canvas._gldrew = true; emit("da " + (mode | 0) + " " + (first | 0) + " " + (count | 0) + " " + (n | 0)); };
    gl.drawElementsInstanced = function (mode, count, type, offset, n) { canvas._gldrew = true; emit("de " + (mode | 0) + " " + (count | 0) + " " + (type | 0) + " " + (offset | 0) + " " + (n | 0)); };
    gl.drawRangeElements = function (mode, a, b, count, type, offset) { gl.drawElements(mode, count, type, offset); };
    gl.drawBuffers = function () {}; gl.readBuffer = function () {};
    // ---- textures
    gl.createTexture = function () { return make("texture"); };
    gl.activeTexture = function (u) { S.unit = Math.max(0, (u | 0) - 0x84C0); emit("at " + S.unit); };
    gl.bindTexture = function (target, t) { texUnits[S.unit + ":" + target] = t || null; emit("bt " + (target | 0) + " " + id(t)); };
    gl.deleteTexture = function (t) { if (t && !t._del) { t._del = true; emit("dt " + t._id); } };
    gl.isTexture = function (t) { return !!(t && t._k === "texture" && !t._del); };
    gl.texParameteri = gl.texParameterf = function (target, p, v) { emit("tp " + (target | 0) + " " + (p | 0) + " " + (v | 0)); };
    gl.getTexParameter = function () { return null; };
    gl.generateMipmap = function () {};
    function rowsFlipped(u8, w, h) { // the rows of a picture the other way up
      if (!flipY || !h || u8.length % h) return u8; var row = u8.length / h, out = new Uint8Array(u8.length);
      for (var y = 0; y < h; y++) out.set(u8.subarray(y * row, (y + 1) * row), (h - 1 - y) * row);
      return out;
    }
    function texData(what, target, level, ifmt, x, y, w, h, fmt, type, px, off) {
      var head = what === "ti" ? "ti " + (target | 0) + " " + (level | 0) + " " + (ifmt | 0) + " " + (w | 0) + " " + (h | 0) : "ts " + (target | 0) + " " + (level | 0) + " " + (x | 0) + " " + (y | 0) + " " + (w | 0) + " " + (h | 0);
      emit(head + " " + (fmt | 0) + " " + (type | 0) + " " + (px == null ? "-" : hexOf(rowsFlipped(glBytes(px, off), w, h))));
    }
    function texSource(src) { // a picture element handed over as a texture: its bytes when the page has them
      if (src && src.data && src.width && src.height) return { w: src.width, h: src.height, px: src.data };
      return null;
    }
    gl.texImage2D = function (target, level, ifmt, a, b, c, d, e, f, g) {
      if (arguments.length >= 9) { texData("ti", target, level, ifmt, 0, 0, a, b, d, e, f, g); return; }
      var s = texSource(c);
      if (s) texData("ti", target, level, ifmt, 0, 0, s.w, s.h, a, b, s.px, 0);
      else { no("texImage2D from an image, a canvas or a video"); texData("ti", target, level, ifmt, 0, 0, 1, 1, 0x1908, 0x1401, new Uint8Array([0, 0, 0, 255]), 0); }
    };
    gl.texSubImage2D = function (target, level, x, y, a, b, c, d, e, f) {
      if (arguments.length >= 9) { texData("ts", target, level, 0, x, y, a, b, c, d, e, f); return; }
      var s = texSource(c);
      if (s) texData("ts", target, level, 0, x, y, s.w, s.h, a, b, s.px, 0); else no("texSubImage2D from an image, a canvas or a video");
    };
    gl.texStorage2D = function (target, levels, ifmt, w, h) { texData("ti", target, 0, ifmt, 0, 0, w, h, 0x1908, 0x1401, null, 0); };
    // ---- drawing into a texture
    gl.createFramebuffer = function () { return make("framebuffer"); };
    gl.bindFramebuffer = function (target, f) { S.fb = f || null; emit("fb " + id(f)); };
    gl.deleteFramebuffer = function (f) { if (f && !f._del) { f._del = true; emit("df " + f._id); } };
    gl.isFramebuffer = function (f) { return !!(f && f._k === "framebuffer" && !f._del); };
    gl.framebufferTexture2D = function (target, attach, textarget, t, level) { emit("ft " + (attach | 0) + " " + (textarget | 0) + " " + id(t) + " " + (level | 0)); };
    gl.checkFramebufferStatus = function () { return 0x8CD5; };
    gl.createRenderbuffer = function () { return make("renderbuffer"); };
    gl.bindRenderbuffer = function (target, r) { S.rb = r || null; emit("rb " + id(r)); };
    gl.renderbufferStorage = function (target, ifmt, w, h) { emit("rs " + (ifmt | 0) + " " + (w | 0) + " " + (h | 0)); };
    gl.renderbufferStorageMultisample = function (target, n, ifmt, w, h) { emit("rs " + (ifmt | 0) + " " + (w | 0) + " " + (h | 0)); };
    gl.framebufferRenderbuffer = function (target, attach, rbt, r) { emit("fr " + (attach | 0) + " " + id(r)); };
    gl.deleteRenderbuffer = function (r) { if (r) r._del = true; };
    gl.isRenderbuffer = function (r) { return !!(r && r._k === "renderbuffer" && !r._del); };
    gl.invalidateFramebuffer = function () {}; gl.invalidateSubFramebuffer = function () {};
    gl.readPixels = function () { no("readPixels"); };
    // ---- what a page asks back
    gl.getError = function () { return 0; };
    gl.isContextLost = function () { return false; };
    gl.getContextAttributes = function () { var o = {}; Object.keys(at).forEach(function (k) { o[k] = at[k]; }); return o; };
    gl.getShaderPrecisionFormat = function (st, pt) { return pt >= 0x8DF3 ? { rangeMin: 31, rangeMax: 30, precision: 0 } : { rangeMin: 127, rangeMax: 127, precision: 23 }; };
    var EXT = {
      WEBGL_lose_context: function () { return { loseContext: function () {}, restoreContext: function () {} }; },
      WEBGL_debug_renderer_info: function () { return { UNMASKED_VENDOR_WEBGL: 0x9245, UNMASKED_RENDERER_WEBGL: 0x9246 }; },
      OES_element_index_uint: function () { return two ? null : {}; },
      OES_texture_float: function () { return two ? null : {}; },
      OES_texture_half_float: function () { return two ? null : { HALF_FLOAT_OES: 0x8D61 }; },
      OES_texture_float_linear: function () { return {}; },
      OES_texture_half_float_linear: function () { return two ? null : {}; },
      OES_standard_derivatives: function () { return two ? null : { FRAGMENT_SHADER_DERIVATIVE_HINT_OES: 0x8B8B }; },
      EXT_blend_minmax: function () { return two ? null : { MIN_EXT: 0x8007, MAX_EXT: 0x8008 }; },
      OES_vertex_array_object: function () { return two ? null : { VERTEX_ARRAY_BINDING_OES: 0x85B5, createVertexArrayOES: gl.createVertexArray, bindVertexArrayOES: gl.bindVertexArray, deleteVertexArrayOES: gl.deleteVertexArray, isVertexArrayOES: gl.isVertexArray }; },
      ANGLE_instanced_arrays: function () { return two ? null : { VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE: 0x88FE, drawArraysInstancedANGLE: gl.drawArraysInstanced, drawElementsInstancedANGLE: gl.drawElementsInstanced, vertexAttribDivisorANGLE: gl.vertexAttribDivisor }; }
    };
    gl.getSupportedExtensions = function () { return Object.keys(EXT).filter(function (k) { return EXT[k]() !== null; }); };
    gl.getExtension = function (name) { return EXT[name] ? EXT[name]() : null; };
    gl.getParameter = function (p) {
      switch (p) {
        case 0x1F00: return "HOM3"; case 0x1F01: return "HOM3 engine"; case 0x9245: return "HOM3"; case 0x9246: return "HOM3 engine (software)";
        case 0x1F02: return two ? "WebGL 2.0 (HOM3 engine)" : "WebGL 1.0 (HOM3 engine)";
        case 0x8B8C: return two ? "WebGL GLSL ES 3.00 (HOM3 engine)" : "WebGL GLSL ES 1.0 (HOM3 engine)";
        case 0xD33: case 0x84E8: case 0x851C: return 4096; case 0x8073: return 256;
        case 0xD3A: return new Int32Array([4096, 4096]);
        case 0x8869: return 16; case 0x8872: return 16; case 0x8B4C: return 16; case 0x8B4D: return 32;
        case 0x8DFB: case 0x8DFD: return 1024; case 0x8DFC: return 30; case 0x8824: return 1; case 0x8CDF: return 1; case 0x8D57: return 0; case 0x8D6B: return 0x3FFFFFFF;
        case 0x846D: return new Float32Array([1, 1023]); case 0x846E: return new Float32Array([1, 1]);
        case 0xD50: return 8; case 0xD52: case 0xD53: case 0xD54: return 8; case 0xD55: return at.alpha ? 8 : 0; case 0xD56: return at.depth ? 24 : 0; case 0xD57: return 0;
        case 0x80A8: case 0x80A9: return 0;
        case 0xBA2: return new Int32Array(S.viewport); case 0xC10: return new Int32Array(S.scissor); case 0xC22: return new Float32Array(S.clear);
        case 0x8B8D: return S.prog; case 0x8894: return S.ab; case 0x8895: return S.eab; case 0x85B5: return S.vao; case 0x8CA6: return S.fb; case 0x8CA7: return S.rb;
        case 0x84E0: return 0x84C0 + S.unit; case 0x8069: return texUnits[S.unit + ":" + 0xDE1] || null; case 0x8514: return texUnits[S.unit + ":" + 0x8513] || null;
        case 0x80C9: return S.blend[0]; case 0x80C8: return S.blend[1]; case 0x80CB: return S.blend[2]; case 0x80CA: return S.blend[3]; case 0x8009: return S.beq[0]; case 0x883D: return S.beq[1];
        case 0xB74: return S.depthFunc; case 0xB72: return S.depthMask; case 0xB45: return S.cull; case 0xB46: return S.front; case 0xC23: return S.colorMask.slice(); case 0xB21: return S.lineWidth;
        case 0xB70: return new Float32Array(S.depthRange); case 0xB73: return S.clearDepth; case 0x9240: return flipY; case 0x86A3: return new Uint32Array(0);
        case 0xCF5: case 0xD05: return 4; case 0x8B9A: return 0x1401; case 0x8B9B: return 0x1908;
        default: return (p === 0xBE2 || p === 0xB44 || p === 0xB71 || p === 0xC11 || p === 0xB90 || p === 0x8037 || p === 0xBD0) ? gl.isEnabled(p) : null;
      }
    };
    gl.fenceSync = function () { return make("sync"); }; gl.clientWaitSync = function () { return 0x911C; }; gl.getSyncParameter = function () { return 0x9119; }; gl.deleteSync = function () {}; gl.isSync = function (s) { return !!(s && s._k === "sync"); };
    gl.getUniformBlockIndex = function () { no("uniform blocks"); return 0xFFFFFFFF; };
    gl.getFragDataLocation = function () { return 0; };
    // a call WebGL has and this context does not: said once in the engine's log, and nothing done
    return new Proxy(gl, { get: function (t, k) {
      if (k in t) return t[k];
      if (typeof k !== "string" || GL_FNS.indexOf(k) < 0) return undefined;
      return (t[k] = function () { no(k); return null; });
    } });
  }
  EP.getContext = function (kind, attrs) {
    if (this.localName !== "canvas") return null;
    kind = String(kind); if (kind === "experimental-webgl") kind = "webgl";
    // a canvas has one kind of context: the kind first asked for
    if (this._ckind && this._ckind !== kind) return null;
    if (kind !== "2d" && kind !== "webgl" && kind !== "webgl2") return null;
    this._ckind = kind;
    return this._ctx || (this._ctx = kind === "2d" ? ctx2d(this) : ctxgl(this, kind, attrs));
  };
  EP.toDataURL = function () { return "data:,"; };
  EP.toBlob = function (cb) { if (typeof cb === "function") cb(null); };
  Object.defineProperty(EP, "children", { get: function () { return this.childNodes.filter(function (c) { return c.nodeType === 1; }); } });
  Object.defineProperty(EP, "childElementCount", { get: function () { return this.children.length; } });
  Object.defineProperty(EP, "firstElementChild", { get: function () { return this.children[0] || null; } });
  Object.defineProperty(EP, "lastElementChild", { get: function () { var c = this.children; return c[c.length - 1] || null; } });
  Object.defineProperty(EP, "nextElementSibling", { get: function () { var n = this.nextSibling; while (n && n.nodeType !== 1) n = n.nextSibling; return n; } });
  Object.defineProperty(EP, "previousElementSibling", { get: function () { var n = this.previousSibling; while (n && n.nodeType !== 1) n = n.previousSibling; return n; } });
  Object.defineProperty(EP, "innerText", { get: function () { return this.textContent; }, set: function (v) { this.textContent = v; } });
  Object.defineProperty(EP, "innerHTML", {
    get: function () { var s = ""; for (var i = 0; i < this.childNodes.length; i++) s += ser(this.childNodes[i]); return s; },
    set: function (h) { var gone = this.childNodes; gone.forEach(function (c) { c.parentNode = null; }); this.childNodes = []; parseInto(String(h == null ? "" : h), this); dirty();
      if (observers.length) mutated({ type: "childList", target: this, addedNodes: this.childNodes.slice(), removedNodes: gone }); }
  });
  Object.defineProperty(EP, "outerHTML", { get: function () { return ser(this); },
    set: function (h) { var p = this.parentNode; if (!p) return; var f = new Fragment(); parseInto(String(h), f); p.insertBefore(f, this); p.removeChild(this); } });
  EP.insertAdjacentHTML = function (pos, h) {
    var f = new Fragment(); parseInto(String(h), f); pos = String(pos).toLowerCase();
    if (pos === "beforebegin") this.parentNode && this.parentNode.insertBefore(f, this);
    else if (pos === "afterbegin") this.insertBefore(f, this.firstChild);
    else if (pos === "beforeend") this.appendChild(f);
    else if (pos === "afterend") this.parentNode && this.parentNode.insertBefore(f, this.nextSibling);
  };
  EP.insertAdjacentElement = function (pos, el) { var f = new Fragment(); f.appendChild(el); pos = String(pos).toLowerCase();
    if (pos === "beforebegin") this.parentNode.insertBefore(f, this); else if (pos === "afterbegin") this.insertBefore(f, this.firstChild);
    else if (pos === "beforeend") this.appendChild(f); else this.parentNode.insertBefore(f, this.nextSibling); return el; };
  EP.append = function () { for (var i = 0; i < arguments.length; i++) { var a = arguments[i]; this.appendChild(typeof a === "string" ? new Text(a) : a); } };
  EP.prepend = function () { var first = this.firstChild; for (var i = 0; i < arguments.length; i++) { var a = arguments[i]; this.insertBefore(typeof a === "string" ? new Text(a) : a, first); } };
  EP.replaceChildren = function () { this.childNodes.forEach(function (c) { c.parentNode = null; }); this.childNodes = []; this.append.apply(this, arguments); dirty(); };
  EP.replaceWith = function (n) { if (this.parentNode) this.parentNode.replaceChild(typeof n === "string" ? new Text(n) : n, this); };
  EP.before = function (n) { if (this.parentNode) this.parentNode.insertBefore(typeof n === "string" ? new Text(n) : n, this); };
  EP.after = function (n) { if (this.parentNode) this.parentNode.insertBefore(typeof n === "string" ? new Text(n) : n, this.nextSibling); };
  EP.cloneNode = function (deep) { var c = new Element(this.localName); c.attrs = this.attrs.map(function (a) { return [a[0], a[1]]; });
    if (this._ran) c._ran = true; if (this._parsed) c._parsed = true; // a script that has run (or came as markup) stays so in its copy
    if (deep) this.childNodes.forEach(function (k) { c.appendChild(k.nodeType === 1 ? k.cloneNode(true) : (k.nodeType === 3 ? new Text(k.data) : new Comment(k.data))); }); return c; };
  EP.querySelector = function (s) { return qsa(this, s, true)[0] || null; };
  EP.querySelectorAll = function (s) { return qsa(this, s, false); };
  // a document fragment answers the same questions as an element (a template's content is one)
  var FP = Fragment.prototype;
  Object.defineProperty(FP, "children", { get: function () { return this.childNodes.filter(function (c) { return c.nodeType === 1; }); } });
  Object.defineProperty(FP, "firstElementChild", { get: function () { return this.children[0] || null; } });
  Object.defineProperty(FP, "lastElementChild", { get: function () { var c = this.children; return c[c.length - 1] || null; } });
  Object.defineProperty(FP, "childElementCount", { get: function () { return this.children.length; } });
  Object.defineProperty(FP, "textContent", { get: function () { return this.childNodes.map(function (c) { return c.nodeType === 8 ? "" : (c.nodeType === 3 ? c.data : c.textContent); }).join(""); } });
  FP.querySelector = EP.querySelector; FP.querySelectorAll = EP.querySelectorAll;
  FP.getElementById = function (id) { return qsa(this, "#" + String(id).replace(/([^\w-])/g, "\\$1"), true)[0] || null; };
  FP.append = EP.append; FP.prepend = EP.prepend;
  FP.cloneNode = function (deep) { var f = new Fragment(); if (deep) this.childNodes.forEach(function (k) { f.appendChild(k.nodeType === 1 ? k.cloneNode(true) : (k.nodeType === 3 ? new Text(k.data) : new Comment(k.data))); }); return f; };
  // <template>: what is written inside it lives in its content (a fragment), ready to be cloned
  // into the page; the template itself shows nothing
  Object.defineProperty(EP, "content", { get: function () {
    if (this.localName !== "template") return undefined;
    var f = this._content;
    if (!f || this.childNodes.length) { f = this._content = new Fragment(); this.childNodes.slice().forEach(function (c) { f.appendChild(c); }); }
    return f;
  } });
  EP.getElementsByTagName = function (t) { return qsa(this, t, false); };
  EP.getElementsByClassName = function (c) { return qsa(this, "." + c.trim().split(/\s+/).join("."), false); };
  EP.matches = function (s) { return selList(s).some(function (sel) { return matchSel(this, sel); }, this); };
  EP.closest = function (s) { var n = this; while (n && n.nodeType === 1) { if (n.matches(s)) return n; n = n.parentNode; } return null; };
  EP.click = function () { if (this.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })) && isFileInput(this)) askFile(this); };
  EP.focus = function () {
    doc.activeElement = this;
    // a script that focuses a field while a tap or a key is being handled gives it the
    // keyboard, as a phone's browser does (not on its own, from a timer or at load)
    if (gesture && isTextField(this) && !this.disabled) { setFocus(this); if (!this._jid) { this._jid = String(nextId++); byJid[this._jid] = this; } out.focus = this._jid; }
  };
  EP.blur = function () { if (doc.activeElement === this) doc.activeElement = null; if (focused === this) { setFocus(null); out.focus = ""; } }; EP.select = function () { selected = this; if (typeof this.setSelectionRange === "function") try { this.setSelectionRange(0, String(this.value || "").length); } catch (e) {} };
  EP.submit = function () { submitForm(this); };
  EP.reset = function () { this.querySelectorAll("input, textarea").forEach(function (i) { i._v = undefined; }); };
  EP.showModal = function () { this.setAttribute("open", ""); }; EP.show = EP.showModal;
  EP.close = function (v) { if (!this.hasAttribute("open")) return; this.removeAttribute("open"); if (v !== undefined) this.returnValue = String(v); this.dispatchEvent(new Event("close")); };
  EP.showPopover = function () { this.setAttribute("data-popover-open", ""); this.dispatchEvent(new Event("toggle")); };
  EP.hidePopover = function () { this.removeAttribute("data-popover-open"); this.dispatchEvent(new Event("toggle")); };
  EP.togglePopover = function (on) { var want = on === undefined ? !this.hasAttribute("data-popover-open") : !!on; if (want) this.showPopover(); else this.hidePopover(); return want; };
  EP.checkValidity = function () { return true; }; EP.reportValidity = function () { return true; };
  Object.defineProperty(EP, "form", { get: function () { return this.closest("form"); } });
  Object.defineProperty(EP, "elements", { get: function () { return this.querySelectorAll("input, select, textarea, button"); } });
  // tables: rows, sections, cells and their places, as HTMLTableElement and the rest give them
  function kidsOf(el, names) { var out = []; el.childNodes.forEach(function (k) { if (k.nodeType === 1 && names.indexOf(k.localName) >= 0) out.push(k); }); return out; }
  function tableRows(t) {
    var head = [], body = [], foot = [];
    t.childNodes.forEach(function (k) {
      if (k.nodeType !== 1) return;
      if (k.localName === "thead") head = head.concat(kidsOf(k, ["tr"]));
      else if (k.localName === "tfoot") foot = foot.concat(kidsOf(k, ["tr"]));
      else if (k.localName === "tbody") body = body.concat(kidsOf(k, ["tr"]));
      else if (k.localName === "tr") body.push(k);
    });
    return head.concat(body, foot);
  }
  function rowsOf(el) { return el.localName === "table" ? tableRows(el) : kidsOf(el, ["tr"]); }
  function section(t, name, make) {
    var s = kidsOf(t, [name])[0];
    if (!s && make) { s = doc.createElement(name); if (name === "thead") t.insertBefore(s, kidsOf(t, ["tbody", "tr", "tfoot"])[0] || null); else t.appendChild(s); }
    return s || null;
  }
  Object.defineProperty(EP, "rows", { get: function () { return rowsOf(this); } });
  Object.defineProperty(EP, "tBodies", { get: function () { return kidsOf(this, ["tbody"]); } });
  Object.defineProperty(EP, "tHead", { get: function () { return section(this, "thead", false); } });
  Object.defineProperty(EP, "tFoot", { get: function () { return section(this, "tfoot", false); } });
  Object.defineProperty(EP, "caption", { get: function () { return kidsOf(this, ["caption"])[0] || null; } });
  Object.defineProperty(EP, "cells", { get: function () { return kidsOf(this, ["td", "th"]); } });
  Object.defineProperty(EP, "cellIndex", { get: function () { return this.parentNode ? kidsOf(this.parentNode, ["td", "th"]).indexOf(this) : -1; } });
  Object.defineProperty(EP, "rowIndex", { get: function () { var t = this.parentNode; while (t && t.localName !== "table") t = t.parentNode; return t ? tableRows(t).indexOf(this) : -1; } });
  Object.defineProperty(EP, "sectionRowIndex", { get: function () { return this.parentNode ? rowsOf(this.parentNode).indexOf(this) : -1; } });
  Object.defineProperty(EP, "colSpan", { get: function () { return Math.max(1, parseInt(this.getAttribute("colspan"), 10) || 1); }, set: function (n) { this.setAttribute("colspan", String(n)); } });
  Object.defineProperty(EP, "rowSpan", { get: function () { var n = parseInt(this.getAttribute("rowspan"), 10); return isNaN(n) ? 1 : n; }, set: function (n) { this.setAttribute("rowspan", String(n)); } });
  EP.createTHead = function () { return section(this, "thead", true); };
  EP.createTFoot = function () { return section(this, "tfoot", true); };
  EP.createTBody = function () { var b = doc.createElement("tbody"); this.insertBefore(b, kidsOf(this, ["tfoot"])[0] || null); return b; };
  EP.createCaption = function () { var c = this.caption; if (!c) { c = doc.createElement("caption"); this.insertBefore(c, this.firstChild); } return c; };
  EP.deleteTHead = function () { var s = this.tHead; if (s) s.remove(); };
  EP.deleteCaption = function () { var c = this.caption; if (c) c.remove(); };
  EP.insertRow = function (i) {
    // as the HTML standard says (a table's new last row goes with its last row, even in its head)
    var rows = rowsOf(this), tr = doc.createElement("tr");
    if (i === undefined || i === null) i = -1;
    if (i < -1 || i > rows.length) throw notFound("insertRow: index " + i + " out of range");
    if (this.localName === "table" && !rows.length) {
      var tb = kidsOf(this, ["tbody"]).slice(-1)[0];
      if (!tb) { tb = doc.createElement("tbody"); this.appendChild(tb); }
      tb.appendChild(tr);
    } else if (i === -1 || i === rows.length) {
      (this.localName === "table" ? rows[rows.length - 1].parentNode : this).appendChild(tr);
    } else rows[i].parentNode.insertBefore(tr, rows[i]);
    return tr;
  };
  EP.deleteRow = function (i) { var rows = rowsOf(this); if (i === -1) i = rows.length - 1; if (rows[i]) rows[i].remove(); };
  EP.insertCell = function (i) {
    var cells = kidsOf(this, ["td", "th"]), td = doc.createElement("td");
    if (i === undefined || i === null || i === -1 || i >= cells.length) this.appendChild(td); else this.insertBefore(td, cells[i]);
    return td;
  };
  EP.deleteCell = function (i) { var cells = kidsOf(this, ["td", "th"]); if (i === -1) i = cells.length - 1; if (cells[i]) cells[i].remove(); };
  // ---- geometry, scrolling and pointers
  // Where the engine's last layout put each element (told after every layout: __h3_geom), so a
  // page's scripts can measure what they made, scroll it, and follow a finger over it. Panel
  // px come in, CSS px go out. An element with no box of its own (an inline run) answers with
  // the box it sits in; one that is not laid out (display: none) answers zeros, as in a browser.
  var geo = { sc: 1.3, r: {}, s: {}, sy: 0, h: 0, n: 0 }, scrollReq = [], clipOut = null, clipText = "", selected = null, roList = [];
  // heard: where each scrolling box (and the page) was when its scripts last heard a "scroll";
  // shEl / swEl: the box whose scrollHeight / scrollWidth a script has just read (and the answer);
  // pendView: elements to bring into view once they have been laid out; blind: a script measured
  // before the page was ever laid out (it read zeros and is told when the sizes are known).
  var heard = {}, heardSy = 0, shEl = null, shVal = 0, swEl = null, swVal = 0, pendView = [], blind = false;
  var ptr = { el: null, cap: null, taken: false, down: false };
  var INLINE = { span: 1, a: 1, b: 1, i: 1, em: 1, strong: 1, code: 1, small: 1, label: 1, abbr: 1, u: 1, s: 1, sub: 1, sup: 1, mark: 1, kbd: 1, time: 1, cite: 1, q: 1, font: 1, tt: 1, var: 1, samp: 1, bdi: 1, bdo: 1 };
  function gBox(el) { return el && el._jid ? geo.r[el._jid] || null : null; }
  function gNear(el) { // the element's own box, or for an inline run the box it sits in
    var r = gBox(el); if (r || !el || el.nodeType !== 1) return r;
    for (var n = el; n && n.nodeType === 1 && INLINE[n.localName]; n = n.parentNode) { r = gBox(n); if (r) return r; }
    return n && n.nodeType === 1 && n !== el ? gBox(n) : null;
  }
  function rectOf(el) {
    var c = el._rect; // a canvas in the game frame: the frame tells where it is
    if (c) return { x: c.x, y: c.y, top: c.top, left: c.left, right: c.right, bottom: c.bottom, width: c.width, height: c.height };
    var r = gNear(el); if (!r) { if (!geo.n) blind = true; return { x: 0, y: 0, top: 0, left: 0, right: 0, bottom: 0, width: 0, height: 0 }; }
    var y = r.f ? r.y : r.y - geo.sy;
    return { x: r.x, y: y, left: r.x, top: y, right: r.x + r.w, bottom: y + r.h, width: r.w, height: r.h };
  }
  function isRoot(el) { return el === doc.documentElement || el === doc.body; }
  var SCROLL_END = 1 << 30;
  // a script moves a box's content (or the page): the engine is asked, and the answer the script
  // reads back at once is what it asked for. At or past the known end means "the end", wherever
  // that is once what the script has just added is laid out (a log that follows its last line).
  function setScroll(el, x, y) {
    if (!el) return;
    if (isRoot(el)) {
      if (y == null || isNaN(y)) return;
      var max = Math.max(0, geo.h - vh), top = Math.max(0, y);
      geo.sy = Math.min(top, max); scrollReq.push(["", -1, top >= max - 1 && top > 0 ? SCROLL_END : Math.round(top * geo.sc)]); return;
    }
    if (!el._jid) { el._jid = String(nextId++); byJid[el._jid] = el; dirty(); }
    // "the end" is meant by a value at or past the known end, and, for a box no layout has
    // measured yet, by the very scrollHeight (scrollWidth) the script has just read from it
    var st = geo.s[el._jid] || (geo.s[el._jid] = { mx: 0, my: 0, x: 0, y: 0, blind: 1 }), qx = -1, qy = -1;
    if (x != null && !isNaN(x)) { x = Math.max(0, x); qx = (x > 0 && x >= st.mx - 1) || (st.blind && swEl === el && x >= swVal) ? SCROLL_END : Math.round(x * geo.sc); st.x = Math.min(x, st.mx); }
    if (y != null && !isNaN(y)) { y = Math.max(0, y); qy = (y > 0 && y >= st.my - 1) || (st.blind && shEl === el && y >= shVal) ? SCROLL_END : Math.round(y * geo.sc); st.y = Math.min(y, st.my); }
    if (qx >= 0 || qy >= 0) scrollReq.push([el._jid, qx, qy]);
  }
  function scrollArgs(a, b) { return a && typeof a === "object" ? [a.left, a.top] : [a, b]; }
  EP.getBoundingClientRect = function () { return rectOf(this); };
  EP.getClientRects = function () { var r = rectOf(this); return r.width || r.height ? [r] : []; };
  Object.defineProperty(EP, "offsetWidth", { get: function () { return Math.round(rectOf(this).width); } });
  Object.defineProperty(EP, "offsetHeight", { get: function () { return Math.round(rectOf(this).height); } });
  Object.defineProperty(EP, "clientWidth", { get: function () { return isRoot(this) ? vw : Math.round(rectOf(this).width); } });
  Object.defineProperty(EP, "clientHeight", { get: function () { return isRoot(this) ? vh : Math.round(rectOf(this).height); } });
  Object.defineProperty(EP, "offsetParent", { get: function () { if (this === doc.body || !this.isConnected || !gNear(this)) return null; return this.parentNode && this.parentNode.nodeType === 1 ? this.parentNode : null; } });
  Object.defineProperty(EP, "offsetTop", { get: function () { var r = gNear(this), p = this.parentNode && this.parentNode.nodeType === 1 ? gNear(this.parentNode) : null; return r ? Math.round(r.y - (p && !!p.f === !!r.f ? p.y : 0)) : 0; } });
  Object.defineProperty(EP, "offsetLeft", { get: function () { var r = gNear(this), p = this.parentNode && this.parentNode.nodeType === 1 ? gNear(this.parentNode) : null; return r ? Math.round(r.x - (p && !!p.f === !!r.f ? p.x : 0)) : 0; } });
  Object.defineProperty(EP, "scrollTop", { get: function () { if (isRoot(this)) return geo.sy; var q = geo.s[this._jid]; return q ? q.y : 0; }, set: function (v) { setScroll(this, null, +v); } });
  Object.defineProperty(EP, "scrollLeft", { get: function () { if (isRoot(this)) return 0; var q = geo.s[this._jid]; return q ? q.x : 0; }, set: function (v) { setScroll(this, +v, null); } });
  Object.defineProperty(EP, "scrollHeight", { get: function () { if (isRoot(this)) return Math.max(vh, Math.round(geo.h)); var q = geo.s[this._jid], v = Math.round(rectOf(this).height + (q ? q.my : 0)); shEl = this; shVal = v; return v; } });
  Object.defineProperty(EP, "scrollWidth", { get: function () { if (isRoot(this)) return vw; var q = geo.s[this._jid], v = Math.round(rectOf(this).width + (q ? q.mx : 0)); swEl = this; swVal = v; return v; } });
  EP.scrollTo = function (a, b) { var q = scrollArgs(a, b); setScroll(this, q[0] == null ? null : +q[0], q[1] == null ? null : +q[1]); };
  EP.scrollBy = function (a, b) { var q = scrollArgs(a, b); setScroll(this, q[0] == null ? null : this.scrollLeft + (+q[0] || 0), q[1] == null ? null : this.scrollTop + (+q[1] || 0)); };
  // into view: every box between the element and the page that scrolls inside itself is moved
  // so the element shows (at its start, its middle, its end, or only as far as needed)
  function intoView(el, o, later) {
    var block = "start", inline = "nearest";
    if (o === false) block = "end"; else if (o && typeof o === "object") { block = o.block || "start"; inline = o.inline || "nearest"; }
    var r = gBox(el) || (geo.n && INLINE[el.localName] ? gNear(el) : null);
    if (!r) { // not laid out yet (the page's first moments, or an element just added): once it is
      if (!later && pendView.length < 32) pendView.push([el, o]);
      return;
    }
    function want(pos, size, vpos, vsize, cur, how) { // the new offset of a scroller showing [pos, pos+size) in [vpos, vpos+vsize)
      var a = pos - vpos, b = pos + size - (vpos + vsize);
      if (how === "center") return cur + a - (vsize - size) / 2;
      if (how === "end") return cur + b;
      if (how === "nearest") return a < 0 ? cur + a : (b > 0 ? cur + Math.min(a, b) : cur);
      return cur + a;
    }
    for (var n = el.parentNode; n && n.nodeType === 1; n = n.parentNode) {
      var q = geo.s[n._jid], pr = gBox(n); if (!q || !pr) continue;
      if (q.mx > 0) { var nx = want(r.x, r.w, pr.x, pr.w, q.x, inline); if (Math.abs(nx - q.x) >= 1) setScroll(n, nx, null); }
      if (q.my > 0) { var ny = want(r.y, r.h, pr.y, pr.h, q.y, block); if (Math.abs(ny - q.y) >= 1) setScroll(n, null, ny); }
    }
    if (!r.f) { var py = want(r.y, r.h, geo.sy, vh, geo.sy, block); if (Math.abs(py - geo.sy) >= 1) setScroll(doc.documentElement, null, py); }
  }
  EP.scrollIntoView = function (o) { intoView(this, o); };
  EP.scrollIntoViewIfNeeded = function () { intoView(this, { block: "nearest", inline: "nearest" }); };
  EP.setPointerCapture = function () { ptr.cap = this; ptr.taken = true; };
  EP.releasePointerCapture = function () { if (ptr.cap === this) ptr.cap = null; };
  EP.hasPointerCapture = function () { return ptr.cap === this; };
  function depthOf(el) { var d = 0; for (var n = el; n; n = n.parentNode) d++; return d; }
  // the deepest laid-out element at a point of the view (CSS px); what is pinned to the screen
  // lies over the page
  function hitTest(x, y) {
    var best = null, bd = -1, bf = false;
    for (var id in geo.r) {
      var r = geo.r[id], top = r.f ? r.y : r.y - geo.sy;
      if (x < r.x || x >= r.x + r.w || y < top || y >= top + r.h) continue;
      var el = byJid[id]; if (!el || !el.isConnected) continue;
      var d = depthOf(el), f = !!r.f;
      if (!best || (f && !bf) || (f === bf && d >= bd)) { best = el; bd = d; bf = f; }
    }
    return best;
  }

  // ---------------------------------------------------------------- selectors
  function selList(s) { return String(s).split(",").map(function (x) { return parseSel(x.trim()); }).filter(Boolean); }
  function parseSel(s) {
    // compound selectors joined by descendant (" ") or child (">") combinators
    var parts = [], comb = " ", re = /\s*(>|\+|~)\s*|\s+/g, toks = [], last = 0, m;
    s = s.replace(/\s*([>+~])\s*/g, " $1 ");
    var bits = s.split(/\s+/).filter(Boolean);
    for (var i = 0; i < bits.length; i++) {
      var b = bits[i];
      if (b === ">" || b === "+" || b === "~") { comb = b; continue; }
      var c = compound(b); if (!c) return null; c.comb = comb; parts.push(c); comb = " ";
    }
    return parts.length ? parts : null;
  }
  function compound(s) {
    var c = { tag: null, id: null, cls: [], attrs: [], pseudo: [] }, m, re = /([#.]?[\w-]+|\[[^\]]+\]|:[\w-]+(?:\([^)]*\))?|\*)/g;
    var rest = s.replace(re, function (tok) {
      if (tok === "*") return "";
      if (tok[0] === "#") c.id = tok.slice(1); else if (tok[0] === ".") c.cls.push(tok.slice(1));
      else if (tok[0] === "[") { var am = tok.slice(1, -1).match(/^\s*([\w-]+)\s*(?:([~^$*|]?=)\s*["']?([^"']*)["']?)?\s*$/); if (am) c.attrs.push({ n: am[1].toLowerCase(), op: am[2] || "", v: am[3] || "" }); }
      else if (tok[0] === ":") c.pseudo.push(tok.slice(1));
      else c.tag = tok.toLowerCase();
      return "";
    });
    return rest.trim() ? null : c;
  }
  function matchCompound(el, c) {
    if (el.nodeType !== 1) return false;
    if (c.tag && el.localName !== c.tag) return false;
    if (c.id && el.getAttribute("id") !== c.id) return false;
    if (c.cls.length) { var cl = " " + (el.getAttribute("class") || "").split(/\s+/).join(" ") + " "; for (var i = 0; i < c.cls.length; i++) if (cl.indexOf(" " + c.cls[i] + " ") < 0) return false; }
    for (var j = 0; j < c.attrs.length; j++) {
      var a = c.attrs[j], v = el.getAttribute(a.n); if (v === null) return false;
      if (a.op === "=" && v !== a.v) return false; if (a.op === "^=" && v.indexOf(a.v) !== 0) return false;
      if (a.op === "$=" && v.slice(-a.v.length) !== a.v) return false; if (a.op === "*=" && v.indexOf(a.v) < 0) return false;
      if (a.op === "~=" && (" " + v + " ").indexOf(" " + a.v + " ") < 0) return false;
    }
    for (var k = 0; k < c.pseudo.length; k++) {
      var p = c.pseudo[k];
      if (p === "checked" && !el.checked) return false;
      if (p === "disabled" && !el.disabled) return false;
      if (p === "first-child" && el.parentNode && el.parentNode.children[0] !== el) return false;
      if (p === "last-child" && el.parentNode) { var ch = el.parentNode.children; if (ch[ch.length - 1] !== el) return false; }
      var nm = p.match(/^not\((.*)\)$/); if (nm && el.matches(nm[1])) return false;
    }
    return true;
  }
  function matchSel(el, parts) {
    var i = parts.length - 1; if (!matchCompound(el, parts[i])) return false;
    var cur = el;
    for (i = i - 1; i >= 0; i--) {
      var comb = parts[i + 1].comb;
      if (comb === ">") { cur = cur.parentNode; if (!cur || !matchCompound(cur, parts[i])) return false; }
      else if (comb === "+") { cur = cur.previousElementSibling; if (!cur || !matchCompound(cur, parts[i])) return false; }
      else if (comb === "~") { var s = cur.previousElementSibling; while (s && !matchCompound(s, parts[i])) s = s.previousElementSibling; if (!s) return false; cur = s; }
      else { var a = cur.parentNode; while (a && a.nodeType === 1 && !matchCompound(a, parts[i])) a = a.parentNode; if (!a || a.nodeType !== 1) return false; cur = a; }
    }
    return true;
  }
  function qsa(root, s, one) {
    var sels = selList(s), out = [];
    (function walk(n) {
      for (var i = 0; i < n.childNodes.length; i++) {
        var c = n.childNodes[i]; if (c.nodeType !== 1) continue;
        for (var j = 0; j < sels.length; j++) if (matchSel(c, sels[j])) { out.push(c); break; }
        if (one && out.length) return; walk(c); if (one && out.length) return;
      }
    })(root);
    return out;
  }

  // ---------------------------------------------------------------- parse and serialize
  var SECT = { tbody: 1, thead: 1, tfoot: 1 }, CELLEND = { td: 1, th: 1, tr: 1, tbody: 1, thead: 1, tfoot: 1 };
  var AUTO_END = { p: { p: 1, div: 1, ul: 1, ol: 1, table: 1, form: 1, h1: 1, h2: 1, h3: 1, h4: 1, h5: 1, h6: 1, section: 1 },
    li: { li: 1 }, option: { option: 1 }, tr: { tr: 1, tbody: 1, thead: 1, tfoot: 1 }, td: CELLEND, th: CELLEND,
    tbody: SECT, thead: SECT, tfoot: SECT, dt: { dt: 1, dd: 1 }, dd: { dt: 1, dd: 1 } };
  function parseInto(h, parent) {
    var stack = [parent], i = 0, n = h.length;
    function top() { return stack[stack.length - 1]; }
    function text(s) { if (s) top().childNodes.push(withParent(new Text(decode(s)), top())); }
    while (i < n) {
      var lt = h.indexOf("<", i);
      if (lt < 0) { text(h.slice(i)); break; }
      if (lt > i) text(h.slice(i, lt));
      if (h.startsWith("<!--", lt)) { var ce = h.indexOf("-->", lt + 4); var cend = ce < 0 ? n : ce + 3; top().childNodes.push(withParent(new Comment(h.slice(lt + 4, ce < 0 ? n : ce)), top())); i = cend; continue; }
      if (h[lt + 1] === "!" || h[lt + 1] === "?") { var ge = h.indexOf(">", lt); i = ge < 0 ? n : ge + 1; continue; }
      if (h[lt + 1] === "/") {
        var ge2 = h.indexOf(">", lt); var name = h.slice(lt + 2, ge2 < 0 ? n : ge2).trim().toLowerCase(); i = ge2 < 0 ? n : ge2 + 1;
        for (var k = stack.length - 1; k > 0; k--) if (stack[k].localName === name) { stack.length = k; break; }
        continue;
      }
      var m = /^<([a-zA-Z][\w:-]*)/.exec(h.slice(lt, lt + 64));
      if (!m) { text("<"); i = lt + 1; continue; }
      var tag = m[1].toLowerCase(), j = lt + m[0].length, el = new Element(tag);
      // attributes
      while (j < n) {
        while (j < n && /\s/.test(h[j])) j++;
        if (h[j] === ">" || (h[j] === "/" && h[j + 1] === ">")) break;
        var am = /^([^\s=>\/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/.exec(h.slice(j, j + 8192));
        if (!am) { j++; continue; }
        var an = am[1].toLowerCase(), av = am[2] !== undefined ? am[2] : am[3] !== undefined ? am[3] : am[4] !== undefined ? am[4] : "";
        if (el.getAttribute(an) === null) el.attrs.push([an, decode(av)]);
        j += am[0].length;
      }
      // a trailing slash closes an element only inside svg or math; in HTML it is ignored (<div />
      // opens a div, as in a browser)
      var selfClose = h[j] === "/" && (tag === "svg" || tag === "math" || stack.some(function (o) { return o.localName === "svg" || o.localName === "math"; }));
      i = h.indexOf(">", j); i = i < 0 ? n : i + 1;
      // an element whose end tag may be left out ends where the next one starts, and so on up
      // (a row ends a cell and the row before it), as the engine's own parsers do
      while (stack.length > 1 && AUTO_END[top().localName] && AUTO_END[top().localName][tag]) stack.pop();
      top().childNodes.push(withParent(el, top()));
      if (tag === "script") el._parsed = true; // a script that arrives as markup: run at load by the page, never by being moved
      if (VOID[tag] || selfClose) continue;
      if (RAW[tag]) {
        var close = h.toLowerCase().indexOf("</" + tag, i); var body = h.slice(i, close < 0 ? n : close);
        if (body) el.childNodes.push(withParent(new Text(tag === "script" || tag === "style" ? body : decode(body)), el));
        var ce2 = close < 0 ? n : h.indexOf(">", close); i = ce2 < 0 ? n : ce2 + 1; continue;
      }
      stack.push(el);
    }
  }
  function withParent(c, p) { c.parentNode = p; return c; }
  // what never becomes a box of its own: no need to reach it by a tap
  var UNSEEN = { script: 1, style: 1, head: 1, title: 1, meta: 1, link: 1, template: 1, noscript: 1, base: 1, option: 1, optgroup: 1, br: 1, wbr: 1 };
  // The page as HTML. For the page's own scripts (innerHTML, outerHTML): as it is. For the
  // engine (mark): every element carries its place in this document, so a tap is a click on
  // the element under the finger, as in a browser (a handler on a container sees which child
  // was tapped; a field's typing always reaches the document). An element with more to say
  // (a field, a watched control, the bridge's own action) says it in data-h3; the rest carry
  // only data-j.
  function ser(nd, mark) {
    if (nd.nodeType === 3) { var p = nd.parentNode; return p && p.nodeType === 1 && (p.localName === "script" || p.localName === "style") ? nd.data : escText(nd.data); }
    if (nd.nodeType === 8) return "<!--" + nd.data + "-->";
    if (nd.nodeType === 11 || nd.nodeType === 9) { var s0 = ""; for (var k = 0; k < nd.childNodes.length; k++) s0 += ser(nd.childNodes[k], mark); return s0; }
    var attrs = nd.attrs.slice(), act = mark ? jsAction(nd) : null;
    var isField = (nd.localName === "input" && !/^(checkbox|radio|submit|button|reset|file|image|hidden|range)$/i.test(nd.getAttribute("type") || "")) || nd.localName === "textarea";
    // a slider is always a target: a finger moves its value (the page hears input and change)
    var slider = mark && isRange(nd) && !nd.disabled;
    if (slider) { if (!nd._jid) { nd._jid = String(nextId++); byJid[nd._jid] = nd; } act = nd._jid; }
    var had = false; for (var q = 0; q < attrs.length; q++) if (attrs[q][0] === "data-h3") had = true;
    if (mark && nd === focused) attrs.push(["data-focus", "1"]);
    if (mark && !act && !UNSEEN[nd.localName]) {
      if (!nd._jid) { nd._jid = String(nextId++); byJid[nd._jid] = nd; }
      if (isField || had) act = nd._jid; else attrs.push(["data-j", nd._jid]);
    }
    // a frame (an iframe): the engine shows its page in the box the layout gives it, by this
    // number (state() tells the engine which page each frame has)
    if (mark && nd.localName === "iframe" && nd._jid) attrs.push(["data-cv", "f" + nd._jid]);
    if (act) {
      // the element's handlers reach the engine's taps: its id in data-h3 ("js"), beside what the bridge put there
      var at = -1; for (var a = 0; a < attrs.length; a++) if (attrs[a][0] === "data-h3") at = a;
      var o = {}; if (at >= 0) { try { o = JSON.parse(attrs[at][1]); } catch (e) { o = {}; } }
      o.js = act;
      if (slider) {
        var rr = rangeOf(nd);
        o.t = "range"; o.min = rr[0]; o.max = rr[1]; o.step = rr[2];
      }
      if (isField) {
        o.t = o.t || "field";
        // as the converter marks a field: typed as dots, and the number pad for a PIN's digits
        var ft = (nd.getAttribute("type") || "").toLowerCase(), im = (nd.getAttribute("inputmode") || "").toLowerCase();
        if (ft === "password") o.s = "secret";
        if (im === "numeric" || im === "tel" || im === "decimal" || ft === "number" || ft === "tel") o.km = "num";
      }
      if (at >= 0) attrs[at] = ["data-h3", JSON.stringify(o)]; else attrs.push(["data-h3", JSON.stringify(o)]);
    }
    var s = "<" + nd.localName;
    for (var i = 0; i < attrs.length; i++) s += " " + attrs[i][0] + (attrs[i][1] === "" ? "" : "=\"" + escAttr(attrs[i][1]) + "\"");
    s += ">"; if (VOID[nd.localName]) return s;
    for (var j = 0; j < nd.childNodes.length; j++) s += ser(nd.childNodes[j], mark);
    return s + "</" + nd.localName + ">";
  }
  // the control a label works: its for= target, or the control inside it
  function labelControl(lab) {
    var f = lab.getAttribute("for");
    return f ? doc.getElementById(f) : lab.querySelector("input, select, textarea, button");
  }
  function handled(c) {
    var L = c._ls || {};
    return !!(L.click || L.change || L.input || typeof c.onclick === "function" || typeof c.onchange === "function" || typeof c.oninput === "function" ||
      c.hasAttribute("onclick") || c.hasAttribute("onchange") || c.hasAttribute("oninput"));
  }
  // an element a tap or typing reaches through the page's own scripts
  function jsAction(el) {
    var L = el._ls || {};
    // a label whose control the scripts watch (a switch: the checkbox hidden, the label drawn)
    if (el.localName === "label") { var lc = labelControl(el); if (lc && handled(lc)) L = { click: true }; }
    var tappable = L.click || L.pointerdown || L.mousedown || L.touchstart || typeof el.onclick === "function" || el.hasAttribute("onclick");
    var typed = (el.localName === "input" || el.localName === "textarea" || el.localName === "select") &&
      (L.input || L.change || L.keyup || L.keydown || typeof el.oninput === "function" || typeof el.onchange === "function" || el.hasAttribute("oninput") || el.hasAttribute("onchange"));
    // a submit button whose form the scripts handle (an hx-post form, an onsubmit) reaches them too
    var sb = (el.localName === "button" && (el.getAttribute("type") || "submit").toLowerCase() === "submit") || (el.localName === "input" && (el.getAttribute("type") || "").toLowerCase() === "submit");
    var fm = sb ? el.closest("form") : null;
    if (fm && ((fm._ls && fm._ls.submit) || typeof fm.onsubmit === "function" || fm.hasAttribute("onsubmit"))) tappable = true;
    if (!tappable && !typed) return null;
    if (!el._jid) { el._jid = String(nextId++); byJid[el._jid] = el; }
    return el._jid;
  }
  var byJid = {}, selText = "";

  // ---------------------------------------------------------------- events
  // an event made while the engine is handing over what the person did (a tap, a key, a file
  // chosen) is trusted, as a browser marks its own; one a script makes for itself is not
  var trusted = false;
  function Event(type, o) { this.type = type; this.bubbles = !!(o && o.bubbles); this.cancelable = !!(o && o.cancelable); this.defaultPrevented = false; this.detail = o && o.detail; this.timeStamp = now(); this.isTrusted = trusted; }
  Event.prototype = {
    preventDefault: function () { if (this.cancelable) this.defaultPrevented = true; },
    stopPropagation: function () { this._stop = true; },
    stopImmediatePropagation: function () { this._stop = true; this._now = true; }
  };
  function CustomEvent(type, o) { Event.call(this, type, o); }
  CustomEvent.prototype = Object.create(Event.prototype);
  // an event with what the page said of it (where the pointer is, which key): new MouseEvent("click", {clientX: 5})
  var UI_FIELDS = ["clientX", "clientY", "pageX", "pageY", "screenX", "screenY", "offsetX", "offsetY", "movementX", "movementY", "button", "buttons", "pointerId", "pointerType", "isPrimary", "pressure", "width", "height", "key", "code", "keyCode", "which", "repeat", "ctrlKey", "shiftKey", "altKey", "metaKey", "deltaX", "deltaY", "deltaMode", "data", "inputType", "relatedTarget", "view"];
  function UIEvent(type, o) { Event.call(this, type, o); if (o) for (var i = 0; i < UI_FIELDS.length; i++) if (o[UI_FIELDS[i]] !== undefined) this[UI_FIELDS[i]] = o[UI_FIELDS[i]]; }
  UIEvent.prototype = Object.create(Event.prototype);
  function notFound(msg) { var e = new Error(msg); e.name = "NotFoundError"; return e; }

  // ---------------------------------------------------------------- the document and window
  var doc, win, out, timers = [], timerSeq = 1, clock = 0, reqSeq = 1, pending = {}, isDirty = true, lastHtml = "", lastFrames = "[]";
  function dirty() { isDirty = true; }
  function now() { return clock; }
  function err(where, e) {
    var at = "";
    try {
      var fr = e && e.stack ? String(e.stack).split("\n").filter(function (l) { return /^\s*at /.test(l); })[0] : "";
      if (fr) at = " [" + fr.trim().slice(0, 140) + "]";
    } catch (x) { at = ""; }
    log("error in " + where + ": " + (e && e.message ? e.message : String(e)) + at);
  }
  function log() { var a = Array.prototype.slice.call(arguments).map(function (x) { return typeof x === "string" ? x : (function () { try { return JSON.stringify(x); } catch (e) { return String(x); } })(); }); out.log.push(a.join(" ").slice(0, 400)); }

  function Document() { this.nodeType = 9; this.nodeName = "#document"; this.childNodes = []; this.parentNode = null; this.readyState = "loading"; this.cookie = ""; this.activeElement = null; }
  Document.prototype = Object.create(Node.prototype);
  var DP = Document.prototype;
  DP.createElement = function (t) { return new Element(String(t).toLowerCase()); };
  DP.createElementNS = function (ns, t) { return new Element(String(t).toLowerCase()); };
  DP.createTextNode = function (s) { return new Text(String(s)); };
  DP.createComment = function (s) { return new Comment(String(s)); };
  DP.createDocumentFragment = function () { return new Fragment(); };
  DP.getElementById = function (id) { return qsa(this, "#" + String(id).replace(/([^\w-])/g, "\\$1"), true)[0] || byId(this, String(id)); };
  function byId(root, id) { var found = null; (function walk(n) { for (var i = 0; i < n.childNodes.length && !found; i++) { var c = n.childNodes[i]; if (c.nodeType === 1) { if (c.getAttribute("id") === id) { found = c; return; } walk(c); } } })(root); return found; }
  DP.querySelector = EP.querySelector; DP.querySelectorAll = EP.querySelectorAll;
  DP.getElementsByTagName = EP.getElementsByTagName; DP.getElementsByClassName = EP.getElementsByClassName;
  DP.getElementsByName = function (n) { return qsa(this, "[name=\"" + n + "\"]", false); };
  Object.defineProperty(DP, "documentElement", { get: function () { return this.children ? this.childNodes.filter(function (c) { return c.nodeType === 1; })[0] : null; } });
  Object.defineProperty(DP, "children", { get: function () { return this.childNodes.filter(function (c) { return c.nodeType === 1; }); } });
  Object.defineProperty(DP, "body", { get: function () { return this.querySelector("body"); } });
  Object.defineProperty(DP, "head", { get: function () { return this.querySelector("head"); } });
  Object.defineProperty(DP, "title", { get: function () { var t = this.querySelector("title"); return t ? t.textContent : ""; }, set: function (v) { var t = this.querySelector("title"); if (t) t.textContent = v; } });
  DP.execCommand = function (cmd) {
    if (String(cmd).toLowerCase() !== "copy") return false;
    var t = selected && selected.nodeType === 1 && "value" in selected && selected.value != null && (selected.localName === "input" || selected.localName === "textarea") ? String(selected.value) : (selText || "");
    if (!t) return false;
    clipText = t; clipOut = t; return true;
  };
  DP.elementFromPoint = function (x, y) { return hitTest(+x, +y) || this.body; };
  DP.elementsFromPoint = function (x, y) { var e = hitTest(+x, +y), outp = []; for (var n = e; n && n.nodeType === 1; n = n.parentNode) outp.push(n); return outp; };
  Object.defineProperty(DP, "scrollingElement", { get: function () { return this.documentElement; } });
  Object.defineProperty(DP, "fonts", { get: function () { return { ready: Promise.resolve(), load: function () { return Promise.resolve([]); }, check: function () { return true; }, addEventListener: function () {} }; } });
  Object.defineProperty(DP, "hidden", { get: function () { return false; } });
  Object.defineProperty(DP, "visibilityState", { get: function () { return "visible"; } });
  DP.createRange = function () { return { createContextualFragment: function (h) { var f = new Fragment(); parseInto(String(h), f); return f; }, _n: null, _text: function () { return this._n ? this._n.textContent : ""; }, selectNodeContents: function (n) { this._n = n; }, selectNode: function (n) { this._n = n; }, toString: function () { return this._text(); }, setStart: function () {}, setEnd: function () {}, collapse: function () {} }; };
  DP.hasFocus = function () { return true; };
  EP.animate = function () { return { finished: Promise.resolve(), cancel: function () {}, play: function () {}, pause: function () {}, onfinish: null }; };
  EP.getAnimations = function () { return []; };
  EP.getAttributeNames = function () { return this.attrs.map(function (a) { return a[0]; }); };

  function URLish(href) {
    var m = String(href).match(/^(?:(https?:)\/\/([^\/?#]*))?([^?#]*)(\?[^#]*)?(#.*)?$/) || [];
    this.protocol = m[1] || "http:"; this.host = this.hostname = m[2] || "127.0.0.1"; this.pathname = m[3] || "/";
    this.search = m[4] || ""; this.hash = m[5] || ""; this.origin = this.protocol + "//" + this.host;
    this.href = this.origin + this.pathname + this.search + this.hash;
    this.searchParams = new URLSearchParams(this.search);
  }
  URLish.prototype.toString = function () { return this.href; };
  URLish.prototype.toJSON = function () { return this.href; };
  function Request(input, init) {
    init = init || {}; this.url = resolve(typeof input === "string" ? input : (input && (input.url || input.href)) || String(input));
    this.method = String(init.method || (input && input.method) || "GET").toUpperCase(); this.headers = new Headers(init.headers || (input && input.headers && input.headers._h) || {}); this.body = init.body;
  }
  function resolve(u) {
    u = String(u == null ? "" : u);
    // this device's own address written out in full is its path here; any other host stays as
    // written (and is then refused as not a page of this device): the host matched whole, so
    // localhost.example.com is not this device
    if (/^https?:\/\//.test(u)) { var lu = new URLish(u); return /^https?:\/\/(127\.0\.0\.1|localhost)(:\d+)?([\/?#]|$)/i.test(u) ? lu.pathname + lu.search : u; }
    if (u[0] === "/") return u;
    if (u[0] === "?") return G.location.pathname + u;
    var base = G.location.pathname.replace(/[^\/]*$/, ""); return base + u;
  }
  function URLSearchParams(init) {
    this._p = [];
    if (typeof init === "string") init.replace(/^\?/, "").split("&").filter(Boolean).forEach(function (kv) { var i = kv.indexOf("="); this._p.push([dec(i < 0 ? kv : kv.slice(0, i)), dec(i < 0 ? "" : kv.slice(i + 1))]); }, this);
    else if (init && typeof init === "object") { if (init instanceof FormData) this._p = init._p.map(function (x) { return [x[0], String(x[1])]; }); else Object.keys(init).forEach(function (k) { this._p.push([k, String(init[k])]); }, this); }
  }
  function dec(s) { try { return decodeURIComponent(s.replace(/\+/g, " ")); } catch (e) { return s; } }
  URLSearchParams.prototype = {
    get: function (k) { for (var i = 0; i < this._p.length; i++) if (this._p[i][0] === k) return this._p[i][1]; return null; },
    getAll: function (k) { return this._p.filter(function (x) { return x[0] === k; }).map(function (x) { return x[1]; }); },
    set: function (k, v) { this.delete(k); this._p.push([k, String(v)]); }, append: function (k, v) { this._p.push([k, String(v)]); },
    delete: function (k) { this._p = this._p.filter(function (x) { return x[0] !== k; }); }, has: function (k) { return this.get(k) !== null; },
    forEach: function (f) { this._p.forEach(function (x) { f(x[1], x[0]); }); }, entries: function () { return this._p.slice()[Symbol.iterator](); },
    toString: function () { return this._p.map(function (x) { return encodeURIComponent(x[0]) + "=" + encodeURIComponent(x[1]); }).join("&"); }
  };
  URLSearchParams.prototype[Symbol.iterator] = function () { return this._p.slice()[Symbol.iterator](); };
  function FormData(form) {
    this._p = [];
    if (form && form.nodeType === 1) form.querySelectorAll("input, select, textarea").forEach(function (i) {
      var n = i.getAttribute("name"); if (!n || i.disabled) return; var t = (i.getAttribute("type") || "").toLowerCase();
      if ((t === "checkbox" || t === "radio") && !i.checked) return; if (t === "submit" || t === "button") return;
      if (t === "file") { (i._files || []).forEach(function (f) { this._p.push([n, f]); }, this); return; }
      this._p.push([n, i.value]);
    }, this);
  }
  FormData.prototype = Object.create(URLSearchParams.prototype);
  FormData.prototype.append = function (k, v) { this._p.push([k, v]); };
  FormData.prototype.set = function (k, v) { this.delete(k); this._p.push([k, v]); };
  // a file as the page sees it: its name and size; its contents stay on the stick until sent
  function FileRef(name, size, path) {
    this.name = String(name); this.size = +size || 0; this.lastModified = 0; this._path = path;
    var m = /\.([a-z0-9]+)$/i.exec(this.name), ext = m ? m[1].toLowerCase() : "";
    this.type = { txt: "text/plain", md: "text/markdown", json: "application/json", pdf: "application/pdf", png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg",
      gif: "image/gif", webp: "image/webp", zip: "application/zip", csv: "text/csv", html: "text/html" }[ext] || "application/octet-stream";
  }
  FileRef.prototype = {
    text: function () { return Promise.reject(new Error("a file's contents stay on the stick until it is sent")); },
    arrayBuffer: function () { return Promise.reject(new Error("a file's contents stay on the stick until it is sent")); },
    slice: function () { return this; }
  };
  // a blob holds bytes (text as UTF-8), so a script can keep a file it made or fetched
  function Blob(parts, o) {
    var list = [], n = 0;
    (parts || []).forEach(function (x) {
      var u = typeof x === "string" ? new TextEncoder().encode(x) : x instanceof ArrayBuffer ? new Uint8Array(x) : ArrayBuffer.isView(x) ? new Uint8Array(x.buffer, x.byteOffset, x.byteLength) : x instanceof Blob ? x._u : new TextEncoder().encode(String(x));
      list.push(u); n += u.length;
    });
    var all = new Uint8Array(n), at = 0; list.forEach(function (u) { all.set(u, at); at += u.length; });
    this._u = all; this.size = n; this.type = (o && o.type) || "";
  }
  Blob.prototype = {
    text: function () { return Promise.resolve(new TextDecoder().decode(this._u)); },
    arrayBuffer: function () { return Promise.resolve(this._u.buffer.slice(this._u.byteOffset, this._u.byteOffset + this._u.byteLength)); },
    slice: function (a, b, t) { var r = new Blob([], { type: t === undefined ? this.type : t }); r._u = this._u.slice(a === undefined ? 0 : a, b === undefined ? this._u.length : b); r.size = r._u.length; return r; }
  };
  function Headers(h) { this._h = {}; if (h) Object.keys(h).forEach(function (k) { this._h[k.toLowerCase()] = String(h[k]); }, this); }
  Headers.prototype = { get: function (k) { return this._h[String(k).toLowerCase()] || null; }, set: function (k, v) { this._h[String(k).toLowerCase()] = String(v); }, has: function (k) { return String(k).toLowerCase() in this._h; } };
  // An answer that is not text (a sound file, any other file) stays with the engine as bytes
  // (`bin`: its handle there) until a script takes it: as an ArrayBuffer, a blob, or text.
  function Response(status, body, ctype, heads, bin, blen) {
    this.status = status; this.ok = status >= 200 && status < 300; this._b = body || ""; this.headers = new Headers(heads || {}); if (!this.headers.has("content-type")) this.headers.set("content-type", ctype || ""); this.statusText = this.ok ? "OK" : "Error";
    this._bin = bin === undefined || bin === null ? null : bin; this._blen = blen || 0; this._ab = null;
  }
  Response.prototype = {
    _text: function () { if (this._bin !== null && !this._b) { var t = ah("yt " + this._bin); if (typeof t === "string") this._b = t; } return this._b; },
    _bytes: function () {
      if (this._ab) return this._ab;
      if (this._bin !== null) { var b = ah("yb " + this._bin); if (b instanceof ArrayBuffer) { this._ab = b; return b; } throw new TypeError("the file is no longer held"); }
      var u = new TextEncoder().encode(this._b); this._ab = u.buffer; return this._ab;
    },
    text: function () { return Promise.resolve(this._text()); },
    json: function () { var b = this._text(); return new Promise(function (ok, no) { try { ok(JSON.parse(b)); } catch (e) { no(e); } }); },
    arrayBuffer: function () { var me = this; return new Promise(function (ok, no) { try { ok(me._bytes().slice(0)); } catch (e) { no(e); } }); },
    blob: function () { var me = this; return new Promise(function (ok, no) { try { ok(new Blob([me._bytes()], { type: me.headers.get("content-type") || "" })); } catch (e) { no(e); } }); },
    clone: function () { var r = new Response(this.status, this._b, this.headers.get("content-type"), this.headers._h, this._bin, this._blen); r._ab = this._ab; return r; }
  };
  function fetchImpl(input, init) {
    init = init || {};
    if (input instanceof Request) { init = { method: init.method || input.method, headers: init.headers || input.headers, body: init.body !== undefined ? init.body : input.body }; }
    var url = resolve(typeof input === "string" ? input : (input && (input.url || input.href)) || String(input)), method = String(init.method || "GET").toUpperCase(), body = init.body, enc = "none", headers = {};
    if (init.headers) { if (init.headers instanceof Headers) headers = init.headers._h; else Object.keys(init.headers).forEach(function (k) { headers[k.toLowerCase()] = String(init.headers[k]); }); }
    if (body instanceof FormData) {
      // as a browser sends a FormData: multipart, a chosen file by where the chooser found it
      enc = "multipart";
      body = JSON.stringify({ parts: body._p.map(function (x) { return x[1] instanceof FileRef ? { n: x[0], fn: x[1].name, path: x[1]._path } : { n: x[0], v: String(x[1]) }; }) });
    }
    else if (body instanceof URLSearchParams) { enc = "form"; body = body.toString(); }
    else if (body instanceof FileRef) { enc = "file"; body = body._path; } // a chosen file as the whole body
    else if (body != null) {
      // a string the page built: sent as the kind its own Content-Type names (a form, JSON, text)
      var ctq = (headers["content-type"] || "").toLowerCase();
      enc = ctq.indexOf("json") >= 0 ? "json" : ctq.indexOf("x-www-form-urlencoded") >= 0 ? "form" : "text"; body = String(body);
    }
    var id = String(reqSeq++);
    return new Promise(function (ok, no) {
      pending[id] = { ok: ok, no: no };
      out.requests.push({ id: id, method: method, url: url, enc: enc, body: body == null ? "" : body, headers: headers });
    });
  }
  function submitForm(form) {
    var ev = new Event("submit", { bubbles: true, cancelable: true });
    if (!form.dispatchEvent(ev)) return;
    var action = form.getAttribute("action") || G.location.pathname, method = (form.getAttribute("method") || "get").toLowerCase();
    if (method === "dialog") { var dlg = form.closest("dialog"); if (dlg) dlg.close(); return; }
    var fd = new FormData(form), q = new URLSearchParams(fd).toString();
    var parts = (form.getAttribute("enctype") || "").toLowerCase() === "multipart/form-data" || fd._p.some(function (x) { return x[1] instanceof FileRef; });
    if (method !== "get" && parts) { fetchImpl(action, { method: "POST", body: fd }).then(function () { out.nav = out.nav || G.location.pathname; }); return; }
    if (method === "get") out.nav = resolve(action.split("?")[0] + (q ? "?" + q : ""));
    else fetchImpl(action, { method: "POST", body: new URLSearchParams(q) }).then(function (r) { out.nav = out.nav || G.location.pathname; });
  }
  var runAt = -1; // when the timer now running fell due (an animation frame asked from it follows on from then)
  function setTimer(fn, ms, rep, args) {
    var id = timerSeq++; timers.push({ id: id, fn: fn, at: clock + Math.max(0, +ms || 0), every: rep ? Math.max(10, +ms || 0) : 0, args: args || [] }); return id;
  }
  function clearTimer(id) { timers = timers.filter(function (t) { return t.id !== id; }); }
  // localStorage is kept by the engine between pages and across restarts (it gives it at load
  // and takes it back when it changed); sessionStorage between pages until the engine restarts
  var store = {}, storeDirty = false, sess = {}, sessDirty = false;
  function storageOver(get, dirty) {
    var o = { getItem: function (k) { var m = get(); return Object.prototype.hasOwnProperty.call(m, k) ? m[k] : null; },
      setItem: function (k, v) { var m = get(); v = String(v); if (m[k] !== v) { m[k] = v; dirty(); } },
      removeItem: function (k) { var m = get(); if (Object.prototype.hasOwnProperty.call(m, k)) { delete m[k]; dirty(); } },
      clear: function () { var m = get(); Object.keys(m).forEach(function (k) { delete m[k]; }); dirty(); },
      key: function (n) { var ks = Object.keys(get()); return n >= 0 && n < ks.length ? ks[n] : null; } };
    Object.defineProperty(o, "length", { get: function () { return Object.keys(get()).length; } });
    return o;
  }
  var storage = storageOver(function () { return store; }, function () { storeDirty = true; });
  var sessionStore = storageOver(function () { return sess; }, function () { sessDirty = true; });

  // ---------------------------------------------------------------- sound
  // Web Audio and audio elements. Nothing here makes sound: every call goes to the engine's
  // mixer through __h3_host (a line of words; bytes beside it where sound itself crosses: a
  // buffer's samples, a file), and the engine renders it as Chromium's Web Audio would
  // (docs/REFERENCE.md, Sound). Where the host is not there (the DOM check, under node) the same
  // objects exist and nothing sounds.
  var hostFn = typeof G.__h3_host === "function" ? G.__h3_host : null;
  function ah(cmd, data) { if (!hostFn) return undefined; return data === undefined ? hostFn(cmd) : hostFn(cmd, data); }
  var actxSeq = 1, abufSeq = 1, awaveSeq = 1, amediaSeq = 1, actxLive = {}, mediaLive = {}, mediaAll = {}, audioTimer = 0, audioTicks = 0, blobUrls = {}, blobSeq = 1, soundSaid = {};
  // an object the page's scripts let go of is let go of in the mixer too
  var audioGone = hostFn && typeof FinalizationRegistry === "function" ? new FinalizationRegistry(function (w) { ah(w); }) : null;
  var FM = 3.4028234663852886e38;
  function domErr(name, msg) { var e = new Error(msg); e.name = name; return e; }
  function finite(v, what) { v = +v; if (v !== v || v === Infinity || v === -Infinity) throw new TypeError("The provided " + (what || "float") + " value is non-finite."); return v; }
  function atime(t) { t = finite(t, "double"); if (t < 0) throw new RangeError("The time provided (" + t + ") must be a finite non-negative number."); return t; }
  function notBuilt(what) { if (!soundSaid[what]) { soundSaid[what] = 1; log("sound: " + what); } }
  // while a source plays or an element does, the mixer is asked every 40 ms what has ended
  function audioWatch() { if (!audioTimer && hostFn) audioTimer = setTimer(audioPoll, 40, true); }
  function audioPoll() {
    var evs; try { evs = JSON.parse(ah("ev") || "[]"); } catch (e) { evs = []; }
    evs.forEach(function (e) {
      if (e[0] === "e") {
        var c = actxLive[e[1]], n = c && c._live[e[2]];
        if (n) { delete c._live[e[2]]; if (!Object.keys(c._live).length) delete actxLive[e[1]]; n._ended = true; fire(n, new Event("ended")); }
      } else if (e[0] === "m") {
        var el = mediaEl(e[1]), m = el && el._media;
        if (m && e[2] === "ended") { m.ended = true; m.paused = true; delete mediaLive[m.id]; el.dispatchEvent(new Event("timeupdate")); el.dispatchEvent(new Event("pause")); el.dispatchEvent(new Event("ended")); }
      }
    });
    if (++audioTicks % 6 === 0) Object.keys(mediaLive).forEach(function (k) { var el = mediaLive[k], m = el._media; if (m && m.st === 2 && !m.paused) el.dispatchEvent(new Event("timeupdate")); });
    if (!Object.keys(actxLive).length && !Object.keys(mediaLive).length) { clearTimer(audioTimer); audioTimer = 0; }
  }

  // ---- a node's parameter
  function AudioParam(node, name, def, min, max, krate) { this._n = node; this._name = name; this.defaultValue = def; this.minValue = min; this.maxValue = max; this._v = def; this._auto = false; this._k = !!krate; }
  AudioParam.prototype = {
    get value() {
      if (this._auto && this._n) { var r = ah("pg " + this._n._c._id + " " + this._n._id + " " + this._name); if (typeof r === "string" && r !== "") { var v = +r; if (v === v) this._v = v; } }
      return this._v;
    },
    set value(v) { v = finite(v); this._v = Math.fround(Math.min(this.maxValue, Math.max(this.minValue, v))); this._send("v", String(this._v)); },
    get automationRate() { return this._k ? "k-rate" : "a-rate"; },
    set automationRate(r) { if (r !== "a-rate" && r !== "k-rate") return; this._k = r === "k-rate"; if (this._n) ah("pr " + this._n._c._id + " " + this._n._id + " " + this._name + (this._k ? " k" : " a")); },
    _send: function (op, args, data) { if (this._n) ah("pa " + this._n._c._id + " " + this._n._id + " " + this._name + " " + op + (args === undefined ? "" : " " + args), data); return this; },
    setValueAtTime: function (v, t) { v = finite(v); t = atime(t); this._auto = true; return this._send("s", v + " " + t); },
    linearRampToValueAtTime: function (v, t) { v = finite(v); t = atime(t); this._auto = true; return this._send("l", v + " " + t); },
    exponentialRampToValueAtTime: function (v, t) {
      v = finite(v); t = atime(t);
      if (Math.fround(v) === 0) throw new RangeError("Failed to execute 'exponentialRampToValueAtTime' on 'AudioParam': The float target value provided (" + v + ") should not be in the range (-1.40130e-45, 1.40130e-45).");
      this._auto = true; return this._send("e", v + " " + t);
    },
    setTargetAtTime: function (v, t, tc) {
      v = finite(v); t = atime(t); tc = finite(tc, "double");
      if (tc < 0) throw new RangeError("Failed to execute 'setTargetAtTime' on 'AudioParam': Time constant must be a finite non-negative number: " + tc);
      this._auto = true; return this._send("t", v + " " + t + " " + tc);
    },
    setValueCurveAtTime: function (curve, t, d) {
      t = atime(t); d = finite(d, "double");
      if (!(d > 0)) throw new RangeError("Failed to execute 'setValueCurveAtTime' on 'AudioParam': Duration must be a finite positive number: " + d);
      var c = curve instanceof Float32Array ? curve : new Float32Array(curve || []);
      if (c.length < 2) throw domErr("InvalidStateError", "Failed to execute 'setValueCurveAtTime' on 'AudioParam': The curve length provided (" + c.length + ") is less than the minimum bound (2).");
      for (var i = 0; i < c.length; i++) finite(c[i]);
      this._auto = true; return this._send("c", t + " " + d, c);
    },
    cancelScheduledValues: function (t) { t = atime(t); return this._send("x", String(t)); },
    cancelAndHoldAtTime: function (t) { t = atime(t); this._auto = true; return this._send("h", String(t)); }
  };

  // ---- nodes
  function ANode() {}
  ANode.prototype = {
    _init: function (ctx, kind, arg, nin, nout) {
      if (!(ctx instanceof BaseCtx)) throw new TypeError("Failed to construct 'AudioNode': parameter 1 is not of type 'BaseAudioContext'.");
      this._c = ctx; this.context = ctx; this._id = ctx._seq++; this.numberOfInputs = nin; this.numberOfOutputs = nout; this._cc = 2; this._ccm = "max"; this._ci = "speakers";
      ah("nn " + ctx._id + " " + this._id + " " + kind + (arg === undefined ? "" : " " + arg));
      if (audioGone) audioGone.register(this, "nk " + ctx._id + " " + this._id);
    },
    _a: function (attr, v, data) { ah("na " + this._c._id + " " + this._id + " " + attr + " " + v, data); },
    connect: function (dst, out, inp) {
      out = out === undefined ? 0 : out | 0; inp = inp === undefined ? 0 : inp | 0;
      if (out < 0 || out >= this.numberOfOutputs) throw domErr("IndexSizeError", "Failed to execute 'connect' on 'AudioNode': output index (" + out + ") exceeds number of outputs (" + this.numberOfOutputs + ").");
      if (dst instanceof AudioParam) {
        if (!dst._n) return undefined;
        if (dst._n._c !== this._c) throw domErr("InvalidAccessError", "Failed to execute 'connect' on 'AudioNode': cannot connect to an AudioParam belonging to a different audio context.");
        ah("np " + this._c._id + " " + this._id + " " + out + " " + dst._n._id + " " + dst._name);
        (this._to || (this._to = new Set())).add(dst._n); return undefined;
      }
      if (!(dst instanceof ANode)) throw new TypeError("Failed to execute 'connect' on 'AudioNode': parameter 1 is not of type 'AudioNode'.");
      if (dst._c !== this._c) throw domErr("InvalidAccessError", "Failed to execute 'connect' on 'AudioNode': cannot connect to an AudioNode belonging to a different audio context.");
      if (inp < 0 || inp >= dst.numberOfInputs) throw domErr("IndexSizeError", "Failed to execute 'connect' on 'AudioNode': input index (" + inp + ") exceeds number of inputs (" + dst.numberOfInputs + ").");
      ah("nc " + this._c._id + " " + this._id + " " + out + " " + dst._id + " " + inp);
      // what a node plays into is kept with it, as a browser keeps a graph that is still heard
      (this._to || (this._to = new Set())).add(dst); return dst;
    },
    disconnect: function (dst, out, inp) {
      var c = "nd " + this._c._id + " " + this._id + " ", o = out === undefined ? "*" : String(out | 0);
      if (dst === undefined) { ah(c + "* * * *"); this._to = null; return; }
      if (typeof dst === "number") { ah(c + (dst | 0) + " * * *"); return; }
      if (dst instanceof AudioParam) { if (dst._n) ah(c + o + " " + dst._n._id + " * " + dst._name); return; }
      if (dst instanceof ANode) { ah(c + o + " " + dst._id + " " + (inp === undefined ? "*" : String(inp | 0)) + " -"); if (out === undefined && this._to) this._to.delete(dst); return; }
      throw new TypeError("Failed to execute 'disconnect' on 'AudioNode': the destination is not an AudioNode or an AudioParam.");
    },
    addEventListener: Node.prototype.addEventListener, removeEventListener: Node.prototype.removeEventListener,
    dispatchEvent: function (ev) { ev.target = ev.target || this; ev.currentTarget = this; fire(this, ev); return !ev.defaultPrevented; },
    get channelCount() { return this._cc; },
    set channelCount(v) { v = v | 0; if (v < 1 || v > 32) throw domErr("NotSupportedError", "The channel count provided (" + v + ") is outside the range [1, 32]."); this._cc = v; this._a("channelCount", v); },
    get channelCountMode() { return this._ccm; },
    set channelCountMode(v) { var i = ["max", "clamped-max", "explicit"].indexOf(v); if (i < 0) return; this._ccm = v; this._a("channelCountMode", i); },
    get channelInterpretation() { return this._ci; },
    set channelInterpretation(v) { if (v !== "speakers" && v !== "discrete") return; this._ci = v; this._a("channelInterpretation", v === "discrete" ? 1 : 0); }
  };
  function nodeClass(ctor, proto) {
    ctor.prototype = Object.create(ANode.prototype);
    if (proto) Object.defineProperties(ctor.prototype, Object.getOwnPropertyDescriptors(proto));
    Object.defineProperty(ctor.prototype, "constructor", { value: ctor, writable: true, configurable: true });
    return ctor;
  }
  // what a node's constructor was given: its parameters' values and its channel settings
  function nodeOpts(n, o, params) {
    if (!o) return;
    params.forEach(function (p) { if (o[p] !== undefined) n[p].value = o[p]; });
    ["channelCount", "channelCountMode", "channelInterpretation"].forEach(function (k) { if (o[k] !== undefined) n[k] = o[k]; });
  }
  function startSrc(n, when, extra) {
    if (n._started) throw domErr("InvalidStateError", "Failed to execute 'start' on '" + n._kind + "': cannot call start more than once.");
    when = when === undefined ? 0 : finite(when, "double");
    if (when < 0) throw new RangeError("Failed to execute 'start' on '" + n._kind + "': The start time provided (" + when + ") is less than the minimum bound (0).");
    n._started = true; ah("ns " + n._c._id + " " + n._id + " " + when + (extra || ""));
    // a playing source is kept until it ends, whether the page holds it or not
    n._c._live[n._id] = n; actxLive[n._c._id] = n._c; audioWatch();
  }
  function stopSrc(n, when) {
    if (!n._started) throw domErr("InvalidStateError", "Failed to execute 'stop' on '" + n._kind + "': cannot call stop without calling start first.");
    when = when === undefined ? 0 : finite(when, "double");
    if (when < 0) throw new RangeError("Failed to execute 'stop' on '" + n._kind + "': The stop time provided (" + when + ") is less than the minimum bound (0).");
    ah("nx " + n._c._id + " " + n._id + " " + when);
  }
  var DestNode = nodeClass(function AudioDestinationNode(ctx, ch) {
    this._c = ctx; this.context = ctx; this._id = 0; this.numberOfInputs = 1; this.numberOfOutputs = 0; this._cc = ch; this._ccm = "explicit"; this._ci = "speakers"; this.maxChannelCount = ch;
  }, { get channelCount() { return this._cc; }, set channelCount(v) {}, get channelCountMode() { return this._ccm; }, set channelCountMode(v) {} });
  var GainNode = nodeClass(function GainNode(ctx, o) { this._init(ctx, "gain", undefined, 1, 1); this.gain = new AudioParam(this, "gain", 1, -FM, FM); nodeOpts(this, o, ["gain"]); });
  var OSC_TYPES = ["sine", "square", "sawtooth", "triangle"];
  var OscillatorNode = nodeClass(function OscillatorNode(ctx, o) {
    this._init(ctx, "osc", undefined, 0, 1); this._kind = "OscillatorNode"; this._type = "sine"; this.onended = null;
    var nq = ctx.sampleRate / 2; this.frequency = new AudioParam(this, "frequency", 440, -nq, nq); this.detune = new AudioParam(this, "detune", 0, -153600, 153600);
    if (o) { if (o.periodicWave) this.setPeriodicWave(o.periodicWave); else if (o.type !== undefined) this.type = o.type; }
    nodeOpts(this, o, ["frequency", "detune"]);
  }, {
    get type() { return this._type; },
    set type(t) {
      if (t === "custom") throw domErr("InvalidStateError", "Failed to set the 'type' property on 'OscillatorNode': 'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type.");
      if (OSC_TYPES.indexOf(t) < 0) return; this._type = t; this._a("type", t);
    },
    setPeriodicWave: function (w) { if (!(w instanceof PeriodicWave)) throw new TypeError("Failed to execute 'setPeriodicWave' on 'OscillatorNode': parameter 1 is not of type 'PeriodicWave'."); this._type = "custom"; this._wave = w; this._a("wave", w._id); },
    start: function (when) { startSrc(this, when); }, stop: function (when) { stopSrc(this, when); }
  });
  var ConstantSourceNode = nodeClass(function ConstantSourceNode(ctx, o) {
    this._init(ctx, "const", undefined, 0, 1); this._kind = "ConstantSourceNode"; this.onended = null; this.offset = new AudioParam(this, "offset", 1, -FM, FM); nodeOpts(this, o, ["offset"]);
  }, { start: function (when) { startSrc(this, when); }, stop: function (when) { stopSrc(this, when); } });
  var AudioBufferSourceNode = nodeClass(function AudioBufferSourceNode(ctx, o) {
    this._init(ctx, "buf", undefined, 0, 1); this._kind = "AudioBufferSourceNode"; this.onended = null; this._buf = null; this._loop = false; this._lps = 0; this._lpe = 0;
    this.playbackRate = new AudioParam(this, "playbackRate", 1, -FM, FM, true); this.detune = new AudioParam(this, "detune", 0, -FM, FM, true);
    if (o) { if (o.buffer) this.buffer = o.buffer; var me = this; ["loop", "loopStart", "loopEnd"].forEach(function (k) { if (o[k] !== undefined) me[k] = o[k]; }); }
    nodeOpts(this, o, ["playbackRate", "detune"]);
  }, {
    get buffer() { return this._buf; },
    set buffer(b) {
      if (b === null || b === undefined) { this._buf = null; this._a("buffer", 0); return; }
      if (!(b instanceof AudioBuffer)) throw new TypeError("Failed to set the 'buffer' property on 'AudioBufferSourceNode': Failed to convert value to 'AudioBuffer'.");
      if (this._bufSet) throw domErr("InvalidStateError", "Failed to set the 'buffer' property on 'AudioBufferSourceNode': Cannot set buffer to non-null after it has been already been set to a non-null buffer");
      this._bufSet = true; this._buf = b; b._push(); this._a("buffer", b._id);
    },
    get loop() { return this._loop; }, set loop(v) { this._loop = !!v; this._a("loop", v ? 1 : 0); },
    get loopStart() { return this._lps; }, set loopStart(v) { this._lps = finite(v, "double"); this._a("loopStart", this._lps); },
    get loopEnd() { return this._lpe; }, set loopEnd(v) { this._lpe = finite(v, "double"); this._a("loopEnd", this._lpe); },
    start: function (when, offset, duration) {
      var extra = "";
      if (offset !== undefined) {
        offset = finite(offset, "double"); if (offset < 0) throw new RangeError("Failed to execute 'start' on 'AudioBufferSourceNode': The offset provided (" + offset + ") is less than the minimum bound (0).");
        extra = " " + offset;
        if (duration !== undefined) { duration = finite(duration, "double"); if (duration < 0) throw new RangeError("Failed to execute 'start' on 'AudioBufferSourceNode': The duration provided (" + duration + ") is less than the minimum bound (0)."); extra += " " + duration; }
      }
      // the buffer as it is now is what plays (what a script wrote into it since it was set)
      if (this._buf && !this._started && this._buf._push()) this._a("buffer", this._buf._id);
      startSrc(this, when, extra);
    },
    stop: function (when) { stopSrc(this, when); }
  });
  var BQ_TYPES = ["lowpass", "highpass", "bandpass", "lowshelf", "highshelf", "peaking", "notch", "allpass"];
  var BiquadFilterNode = nodeClass(function BiquadFilterNode(ctx, o) {
    this._init(ctx, "biquad", undefined, 1, 1); this._type = "lowpass"; var nq = ctx.sampleRate / 2;
    this.frequency = new AudioParam(this, "frequency", 350, 0, nq); this.Q = new AudioParam(this, "Q", 1, -FM, FM);
    this.gain = new AudioParam(this, "gain", 0, -FM, 1541.273895263672); this.detune = new AudioParam(this, "detune", 0, -153600, 153600);
    if (o && o.type !== undefined) this.type = o.type; nodeOpts(this, o, ["frequency", "Q", "gain", "detune"]);
  }, {
    get type() { return this._type; }, set type(t) { var i = BQ_TYPES.indexOf(t); if (i < 0) return; this._type = t; this._a("type", i); },
    getFrequencyResponse: function (f, mag, ph) {
      if (!(f instanceof Float32Array) || !(mag instanceof Float32Array) || !(ph instanceof Float32Array)) throw new TypeError("Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': the arrays must be Float32Arrays.");
      if (mag.length !== f.length || ph.length !== f.length) throw domErr("InvalidAccessError", "Failed to execute 'getFrequencyResponse' on 'BiquadFilterNode': the arrays must be the same length.");
      var r = ah("gf " + this._c._id + " " + this._id, f);
      if (r instanceof ArrayBuffer) { var v = new Float32Array(r); mag.set(v.subarray(0, f.length)); ph.set(v.subarray(f.length, 2 * f.length)); }
    }
  });
  var DelayNode = nodeClass(function DelayNode(ctx, o) {
    var max = o && o.maxDelayTime !== undefined ? finite(o.maxDelayTime, "double") : 1;
    if (!(max > 0 && max < 180)) throw domErr("NotSupportedError", "Failed to construct 'DelayNode': The max delay time provided (" + max + ") is outside the range (0, 180).");
    this._init(ctx, "delay", max, 1, 1); this.delayTime = new AudioParam(this, "delayTime", 0, 0, max); nodeOpts(this, o, ["delayTime"]);
  });
  var StereoPannerNode = nodeClass(function StereoPannerNode(ctx, o) { this._init(ctx, "pan", undefined, 1, 1); this._ccm = "clamped-max"; this.pan = new AudioParam(this, "pan", 0, -1, 1); nodeOpts(this, o, ["pan"]); });
  var WaveShaperNode = nodeClass(function WaveShaperNode(ctx, o) {
    this._init(ctx, "shaper", undefined, 1, 1); this._curve = null; this._over = "none";
    if (o) { if (o.curve) this.curve = o.curve; if (o.oversample) this.oversample = o.oversample; } nodeOpts(this, o, []);
  }, {
    get curve() { return this._curve; },
    set curve(c) {
      if (c === null || c === undefined) { this._curve = null; this._a("curve", 0); return; }
      c = c instanceof Float32Array ? new Float32Array(c) : new Float32Array(c);
      if (c.length < 2) throw domErr("InvalidAccessError", "Failed to set the 'curve' property on 'WaveShaperNode': The curve length provided (" + c.length + ") is less than the minimum bound (2).");
      this._curve = c; this._a("curve", c.length, c);
    },
    get oversample() { return this._over; },
    set oversample(v) { if (["none", "2x", "4x"].indexOf(v) < 0) return; this._over = v; if (v !== "none") notBuilt("a WaveShaperNode's oversampling (" + v + ") is not built: its curve is applied as it is"); }
  });
  var DynamicsCompressorNode = nodeClass(function DynamicsCompressorNode(ctx, o) {
    this._init(ctx, "comp", undefined, 1, 1); this._ccm = "clamped-max";
    this.threshold = new AudioParam(this, "threshold", -24, -100, 0, true); this.knee = new AudioParam(this, "knee", 30, 0, 40, true); this.ratio = new AudioParam(this, "ratio", 12, 1, 20, true);
    this.attack = new AudioParam(this, "attack", 0.003, 0, 1, true); this.release = new AudioParam(this, "release", 0.25, 0, 1, true);
    nodeOpts(this, o, ["threshold", "knee", "ratio", "attack", "release"]);
  }, { get reduction() { var r = ah("ng " + this._c._id + " " + this._id); return typeof r === "string" ? +r || 0 : 0; } });
  var ConvolverNode = nodeClass(function ConvolverNode(ctx, o) {
    this._init(ctx, "conv", undefined, 1, 1); this._ccm = "clamped-max"; this._buf = null; this._norm = !(o && o.disableNormalization); if (o && o.buffer) this.buffer = o.buffer; nodeOpts(this, o, []);
  }, {
    get buffer() { return this._buf; },
    set buffer(b) {
      if (b === null || b === undefined) { this._buf = null; this._a("kernel", "0 0"); return; }
      if (!(b instanceof AudioBuffer)) throw new TypeError("Failed to set the 'buffer' property on 'ConvolverNode': Failed to convert value to 'AudioBuffer'.");
      if (b.sampleRate !== this._c.sampleRate) throw domErr("NotSupportedError", "Failed to set the 'buffer' property on 'ConvolverNode': The buffer sample rate of " + b.sampleRate + " does not match the context rate of " + this._c.sampleRate + " Hz.");
      if ([1, 2, 4].indexOf(b.numberOfChannels) < 0) throw domErr("NotSupportedError", "Failed to set the 'buffer' property on 'ConvolverNode': The buffer must have 1, 2, or 4 channels, not " + b.numberOfChannels);
      this._buf = b; b._push(); this._a("kernel", b._id + " " + (this._norm ? 1 : 0));
    },
    get normalize() { return this._norm; }, set normalize(v) { this._norm = !!v; }
  });
  var ChannelSplitterNode = nodeClass(function ChannelSplitterNode(ctx, o) {
    var n = o && o.numberOfOutputs !== undefined ? o.numberOfOutputs | 0 : 6; if (n < 1 || n > 32) throw domErr("IndexSizeError", "Failed to construct 'ChannelSplitterNode': The number of outputs provided (" + n + ") is outside the range [1, 32].");
    this._init(ctx, "split", n, 1, n); this._cc = n; this._ccm = "explicit"; this._ci = "discrete";
  });
  var ChannelMergerNode = nodeClass(function ChannelMergerNode(ctx, o) {
    var n = o && o.numberOfInputs !== undefined ? o.numberOfInputs | 0 : 6; if (n < 1 || n > 32) throw domErr("IndexSizeError", "Failed to construct 'ChannelMergerNode': The number of inputs provided (" + n + ") is outside the range [1, 32].");
    this._init(ctx, "merge", n, n, 1); this._cc = 1; this._ccm = "explicit"; if (n > 2) notBuilt("a ChannelMergerNode of " + n + " inputs: the first two are heard (left and right)");
  });
  var AnalyserNode = nodeClass(function AnalyserNode(ctx, o) {
    this._init(ctx, "analyser", undefined, 1, 1); this._fft = 2048; this.minDecibels = -100; this.maxDecibels = -30; this.smoothingTimeConstant = 0.8; this._at = -1; this._mag = null;
    if (o) { var me = this; ["fftSize", "minDecibels", "maxDecibels", "smoothingTimeConstant"].forEach(function (k) { if (o[k] !== undefined) me[k] = o[k]; }); } nodeOpts(this, o, []);
  }, {
    get fftSize() { return this._fft; },
    set fftSize(v) { v = v | 0; if (v < 32 || v > 32768 || (v & (v - 1))) throw domErr("IndexSizeError", "Failed to set the 'fftSize' property on 'AnalyserNode': The value provided (" + v + ") is not a power of two between 32 and 32768."); this._fft = v; this._mag = null; },
    get frequencyBinCount() { return this._fft / 2; },
    _time: function () { var r = ah("an " + this._c._id + " " + this._id + " t " + this._fft); return r instanceof ArrayBuffer ? new Float32Array(r) : new Float32Array(this._fft); },
    // the spectrum is worked out once for each stretch of sound rendered, however often it is asked for
    _freq: function () {
      var t = this._c.currentTime;
      if (!this._mag || this._mag.length !== this._fft / 2 || t !== this._at) { var r = ah("an " + this._c._id + " " + this._id + " f " + this._fft + " " + (+this.smoothingTimeConstant || 0)); this._mag = r instanceof ArrayBuffer ? new Float32Array(r) : new Float32Array(this._fft / 2); this._at = t; }
      return this._mag;
    },
    getFloatTimeDomainData: function (a) { var t = this._time(), n = Math.min(a.length, t.length); for (var i = 0; i < n; i++) a[i] = t[i]; },
    getByteTimeDomainData: function (a) { var t = this._time(), n = Math.min(a.length, t.length); for (var i = 0; i < n; i++) { var s = 128 * (t[i] + 1); a[i] = s < 0 ? 0 : s > 255 ? 255 : s; } },
    getFloatFrequencyData: function (a) { var m = this._freq(), n = Math.min(a.length, m.length); for (var i = 0; i < n; i++) a[i] = 20 * Math.log10(m[i]); },
    getByteFrequencyData: function (a) {
      var m = this._freq(), n = Math.min(a.length, m.length), lo = +this.minDecibels, hi = +this.maxDecibels, k = hi === lo ? 1 : 1 / (hi - lo);
      for (var i = 0; i < n; i++) { var db = m[i] ? 20 * Math.log10(m[i]) : lo, s = 255 * (db - lo) * k; a[i] = s < 0 ? 0 : s > 255 ? 255 : s; }
    }
  });
  var MediaElementAudioSourceNode = nodeClass(function MediaElementAudioSourceNode(ctx, o) {
    var el = o && o.mediaElement; if (!isMedia(el)) throw new TypeError("Failed to construct 'MediaElementAudioSourceNode': the mediaElement is not an audio or video element.");
    var m = mediaOf(el); if (m.node) throw domErr("InvalidStateError", "Failed to construct 'MediaElementAudioSourceNode': HTMLMediaElement already connected previously to a different MediaElementSourceNode.");
    this._init(ctx, "media", m.id, 0, 1); this.mediaElement = el; m.node = this;
  });
  // nodes that are not built: each exists, so a page that makes one runs on; what it would do
  // to the sound is not done, and the log says so once
  function inertParam(def) { return new AudioParam(null, "", def, -FM, FM); }
  var PannerNode = nodeClass(function PannerNode(ctx, o) {
    this._init(ctx, "pass", undefined, 1, 1); notBuilt("a PannerNode's placing in space is not built: its sound passes through unplaced");
    var me = this; ["positionX", "positionY", "positionZ", "orientationY", "orientationZ"].forEach(function (k) { me[k] = inertParam(0); }); this.orientationX = inertParam(1);
    this.panningModel = "equalpower"; this.distanceModel = "inverse"; this.refDistance = 1; this.maxDistance = 10000; this.rolloffFactor = 1; this.coneInnerAngle = 360; this.coneOuterAngle = 360; this.coneOuterGain = 0;
    if (o) Object.keys(o).forEach(function (k) { if (me[k] instanceof AudioParam) me[k].value = o[k]; else if (k in me && typeof me[k] !== "function" && k[0] !== "_") me[k] = o[k]; });
  }, { setPosition: function (x, y, z) { this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; }, setOrientation: function (x, y, z) { this.orientationX.value = x; this.orientationY.value = y; this.orientationZ.value = z; }, setVelocity: function () {} });
  var IIRFilterNode = nodeClass(function IIRFilterNode(ctx, o) { this._init(ctx, "pass", undefined, 1, 1); notBuilt("an IIRFilterNode's filtering is not built: its sound passes through unfiltered"); },
    { getFrequencyResponse: function (f, mag, ph) { for (var i = 0; i < f.length; i++) { mag[i] = 1; ph[i] = 0; } } });
  var ScriptProcessorNode = nodeClass(function ScriptProcessorNode(ctx, size, nin, nout) {
    this._init(ctx, "mute", undefined, 1, 1); this.bufferSize = size || 4096; this.onaudioprocess = null; notBuilt("a ScriptProcessorNode is not built: it makes no sound and its onaudioprocess is not called");
  });
  var MediaStreamAudioSourceNode = nodeClass(function MediaStreamAudioSourceNode(ctx, o) { this._init(ctx, "mute", undefined, 0, 1); this.mediaStream = o && o.mediaStream; notBuilt("sound from a MediaStream is not built: that node is silent"); });
  var MediaStreamAudioDestinationNode = nodeClass(function MediaStreamAudioDestinationNode(ctx) { this._init(ctx, "mute", undefined, 1, 0); this.stream = { getTracks: function () { return []; }, getAudioTracks: function () { return []; }, getVideoTracks: function () { return []; }, id: "" }; });
  function AudioWorkletNode() { throw domErr("InvalidStateError", "Failed to construct 'AudioWorkletNode': audio worklets are not built on this device."); }
  function AudioListener() {
    var me = this; ["positionX", "positionY", "positionZ", "forwardX", "forwardY", "upX", "upZ"].forEach(function (k) { me[k] = inertParam(0); }); this.forwardZ = inertParam(-1); this.upY = inertParam(1);
  }
  AudioListener.prototype = { setPosition: function (x, y, z) { this.positionX.value = x; this.positionY.value = y; this.positionZ.value = z; },
    setOrientation: function (x, y, z, ux, uy, uz) { this.forwardX.value = x; this.forwardY.value = y; this.forwardZ.value = z; this.upX.value = ux; this.upY.value = uy; this.upZ.value = uz; } };

  // ---- waves and buffers
  function PeriodicWave(ctx, o) {
    o = o || {}; var re = o.real, im = o.imag;
    if (!re && !im) { re = [0, 0]; im = [0, 1]; }
    re = re || new Float32Array(im.length); im = im || new Float32Array(re.length);
    if (re.length !== im.length) throw domErr("IndexSizeError", "Failed to construct 'PeriodicWave': length of real array (" + re.length + ") and length of imaginary array (" + im.length + ") must match.");
    if (re.length < 2) throw domErr("IndexSizeError", "Failed to construct 'PeriodicWave': length of the real part array provided (" + re.length + ") is less than the minimum bound (2).");
    this._id = awaveSeq++; var d = new Float32Array(re.length * 2); d.set(re, 0); d.set(im, re.length);
    ah("pw " + ctx._id + " " + this._id + " " + (o.disableNormalization ? 0 : 1), d);
  }
  // Sound as a page holds it. Its samples are here once a script has asked for them
  // (getChannelData) or written them; the mixer has them from when the buffer is first used
  // (or from the start, for a decoded file and an offline render).
  function AudioBuffer(o) {
    o = o || {}; var n = o.numberOfChannels === undefined ? 1 : o.numberOfChannels | 0, len = Math.floor(+o.length), rate = +o.sampleRate;
    if (!(n >= 1 && n <= 32)) throw domErr("NotSupportedError", "Failed to construct 'AudioBuffer': The number of channels provided (" + o.numberOfChannels + ") is outside the range [1, 32].");
    if (!(len >= 1)) throw domErr("NotSupportedError", "Failed to construct 'AudioBuffer': The number of frames provided (" + o.length + ") is less than or equal to the minimum bound (0).");
    if (!(rate >= 3000 && rate <= 768000)) throw domErr("NotSupportedError", "Failed to construct 'AudioBuffer': The sample rate provided (" + o.sampleRate + ") is outside the range [3000, 768000].");
    this._id = o._id || abufSeq++; this.numberOfChannels = n; this.length = len; this.sampleRate = rate; this.duration = len / rate;
    this._ch = []; this._out = []; this._dirty = []; this._sent = []; this._eng = !!o._eng; this._made = !!o._eng;
    if (audioGone) audioGone.register(this, "bx " + this._id);
  }
  AudioBuffer.prototype = {
    _data: function (c) {
      c = c | 0; if (c < 0 || c >= this.numberOfChannels) throw domErr("IndexSizeError", "Failed to execute 'getChannelData' on 'AudioBuffer': channel index (" + c + ") exceeds number of channels (" + this.numberOfChannels + ")");
      if (!this._ch[c]) { var r = this._eng ? ah("bg " + this._id + " " + c) : undefined; this._ch[c] = r instanceof ArrayBuffer && r.byteLength === this.length * 4 ? new Float32Array(r) : new Float32Array(this.length); this._sent[c] = this._eng; }
      return this._ch[c];
    },
    // the array itself: what a script writes into it later is heard the next time the buffer is used
    getChannelData: function (c) { var a = this._data(c); this._out[c | 0] = true; return a; },
    copyToChannel: function (src, c, off) { var a = this._data(c); off = off === undefined ? 0 : off | 0; var n = Math.max(0, Math.min(src.length, a.length - off)); for (var i = 0; i < n; i++) a[off + i] = src[i]; this._dirty[c | 0] = true; },
    copyFromChannel: function (dst, c, off) { var a = this._data(c); off = off === undefined ? 0 : off | 0; var n = Math.max(0, Math.min(dst.length, a.length - off)); for (var i = 0; i < n; i++) dst[i] = a[off + i]; },
    // the mixer gets the samples a script may have written; true when any were sent
    _push: function () {
      var sent = false, shape = this.numberOfChannels + " " + this.length + " " + this.sampleRate;
      if (!this._made) { ah("bz " + this._id + " " + shape); this._made = true; sent = true; }
      for (var c = 0; c < this.numberOfChannels; c++) {
        if (!this._ch[c] || !(this._out[c] || this._dirty[c] || !this._sent[c])) continue;
        ah("bd " + this._id + " " + c + " " + shape, this._ch[c]); this._sent[c] = true; this._dirty[c] = false; sent = true;
      }
      return sent;
    }
  };
  function engBuffer(id, ch, len, rate) { return new AudioBuffer({ numberOfChannels: ch, length: len, sampleRate: rate, _id: id, _eng: true }); }

  // ---- contexts
  function BaseCtx() {}
  BaseCtx.prototype = {
    _setup: function (off, ch, len, rate) {
      this._id = actxSeq++; this._seq = 1; this._live = {}; this._off = off; this.sampleRate = rate; this._t0 = clock; this.onstatechange = null;
      ah("ac " + this._id + " " + (off ? 1 : 0) + " " + ch + " " + len + " " + rate);
      this.destination = new DestNode(this, ch); this.listener = new AudioListener();
      this.audioWorklet = { addModule: function () { notBuilt("audio worklets are not built"); return Promise.reject(domErr("NotSupportedError", "audio worklets are not built on this device")); } };
      if (audioGone) audioGone.register(this, "ax " + this._id + " close");
    },
    get currentTime() { if (this._tEnd !== undefined) return this._tEnd; var r = ah("at " + this._id); return typeof r === "string" ? +r || 0 : (this._state === "running" ? Math.max(0, (clock - this._t0) / 1000) : 0); },
    get state() { return this._state; },
    _setState: function (s) { if (this._state === s) return; this._state = s; var me = this; Promise.resolve().then(function () { fire(me, new Event("statechange")); }); },
    addEventListener: Node.prototype.addEventListener, removeEventListener: Node.prototype.removeEventListener,
    dispatchEvent: function (ev) { ev.target = ev.target || this; ev.currentTarget = this; fire(this, ev); return !ev.defaultPrevented; },
    createGain: function () { return new GainNode(this); },
    createOscillator: function () { return new OscillatorNode(this); },
    createBufferSource: function () { return new AudioBufferSourceNode(this); },
    createConstantSource: function () { return new ConstantSourceNode(this); },
    createBiquadFilter: function () { return new BiquadFilterNode(this); },
    createDelay: function (max) { return new DelayNode(this, max === undefined ? undefined : { maxDelayTime: max }); },
    createStereoPanner: function () { return new StereoPannerNode(this); },
    createWaveShaper: function () { return new WaveShaperNode(this); },
    createDynamicsCompressor: function () { return new DynamicsCompressorNode(this); },
    createConvolver: function () { return new ConvolverNode(this); },
    createChannelSplitter: function (n) { return new ChannelSplitterNode(this, n === undefined ? undefined : { numberOfOutputs: n }); },
    createChannelMerger: function (n) { return new ChannelMergerNode(this, n === undefined ? undefined : { numberOfInputs: n }); },
    createAnalyser: function () { return new AnalyserNode(this); },
    createPanner: function () { return new PannerNode(this); },
    createIIRFilter: function (ff, fb) { return new IIRFilterNode(this, { feedforward: ff, feedback: fb }); },
    createScriptProcessor: function (size, nin, nout) { return new ScriptProcessorNode(this, size, nin, nout); },
    createBuffer: function (ch, len, rate) { return new AudioBuffer({ numberOfChannels: ch, length: len, sampleRate: rate }); },
    createPeriodicWave: function (re, im, o) { return new PeriodicWave(this, { real: re, imag: im, disableNormalization: !!(o && o.disableNormalization) }); },
    decodeAudioData: function (data, ok, no) {
      var me = this, p = new Promise(function (res, rej) {
        if (!(data instanceof ArrayBuffer)) { rej(new TypeError("Failed to execute 'decodeAudioData' on 'BaseAudioContext': parameter 1 is not of type 'ArrayBuffer'.")); return; }
        var id = abufSeq++, r = ah("dc " + id + " " + me.sampleRate, data);
        if (typeof r === "string" && r !== "" && r[0] !== "!") { var q = r.split(" "); res(engBuffer(id, +q[1], +q[0], +q[2])); }
        else { if (typeof r === "string" && r[0] === "!") log("sound: a file could not be decoded: " + r.slice(1)); rej(domErr("EncodingError", "Unable to decode audio data")); }
      });
      if (typeof ok === "function" || typeof no === "function") p.then(function (b) { if (typeof ok === "function") ok(b); }, function (e) { if (typeof no === "function") no(e); });
      return p;
    }
  };
  // A page's AudioContext runs from the moment it is made (this device's pages are its own app's:
  // there is no visitor's first touch to wait for), at the mixer's rate.
  function AudioContext(o) {
    this._state = "running"; this._setup(false, 2, 0, 48000); this.baseLatency = 512 / 48000; this.outputLatency = 0.02;
    if (o && o.sampleRate && +o.sampleRate !== 48000) notBuilt("an AudioContext at " + o.sampleRate + " Hz was asked for: it runs at 48000 Hz");
  }
  AudioContext.prototype = Object.create(BaseCtx.prototype);
  Object.defineProperties(AudioContext.prototype, Object.getOwnPropertyDescriptors({
    resume: function () { if (this._state === "closed") return Promise.reject(domErr("InvalidStateError", "Cannot resume a closed AudioContext.")); ah("ax " + this._id + " resume"); this._setState("running"); return Promise.resolve(); },
    suspend: function () { if (this._state === "closed") return Promise.reject(domErr("InvalidStateError", "Cannot suspend a closed AudioContext.")); ah("ax " + this._id + " suspend"); this._setState("suspended"); return Promise.resolve(); },
    close: function () { if (this._state === "closed") return Promise.reject(domErr("InvalidStateError", "Cannot close a closed AudioContext.")); ah("ax " + this._id + " close"); this._live = {}; delete actxLive[this._id]; this._setState("closed"); return Promise.resolve(); },
    createMediaElementSource: function (el) { return new MediaElementAudioSourceNode(this, { mediaElement: el }); },
    createMediaStreamSource: function (s) { return new MediaStreamAudioSourceNode(this, { mediaStream: s }); },
    createMediaStreamDestination: function () { return new MediaStreamAudioDestinationNode(this); },
    getOutputTimestamp: function () { return { contextTime: this.currentTime, performanceTime: clock }; },
    setSinkId: function () { return Promise.resolve(); }
  }));
  function OfflineAudioContext(a, b, c) {
    var o = a && typeof a === "object" ? a : { numberOfChannels: a, length: b, sampleRate: c };
    var ch = o.numberOfChannels === undefined ? 1 : o.numberOfChannels | 0, len = Math.floor(+o.length), rate = +o.sampleRate;
    if (!(ch >= 1 && ch <= 32)) throw domErr("NotSupportedError", "Failed to construct 'OfflineAudioContext': The number of channels provided (" + o.numberOfChannels + ") is outside the range [1, 32].");
    if (!(len >= 1)) throw domErr("NotSupportedError", "Failed to construct 'OfflineAudioContext': The number of frames provided (" + o.length + ") is less than the minimum bound (1).");
    if (!(rate >= 3000 && rate <= 768000)) throw domErr("NotSupportedError", "Failed to construct 'OfflineAudioContext': The sampleRate provided (" + o.sampleRate + ") is outside the range [3000, 768000].");
    if (ch > 2) notBuilt("an OfflineAudioContext of " + ch + " channels: two are rendered");
    this._state = "suspended"; this.length = len; this.oncomplete = null; this._setup(true, Math.min(ch, 2), len, rate);
  }
  OfflineAudioContext.prototype = Object.create(BaseCtx.prototype);
  Object.defineProperties(OfflineAudioContext.prototype, Object.getOwnPropertyDescriptors({
    startRendering: function () {
      var me = this;
      if (this._rendered) return Promise.reject(domErr("InvalidStateError", "Failed to execute 'startRendering' on 'OfflineAudioContext': cannot call startRendering more than once"));
      this._rendered = true; this._setState("running");
      var id = abufSeq++, r = ah("ar " + this._id + " " + id);
      audioWatch();
      return new Promise(function (res, rej) {
        if (typeof r !== "string" || !r) { rej(domErr("InvalidStateError", "the sound could not be rendered")); return; }
        var q = r.split(" "), buf = engBuffer(id, +q[1], +q[0], +q[2]);
        me._tEnd = Math.ceil(me.length / 128) * 128 / me.sampleRate; me._setState("closed"); var ev = new Event("complete"); ev.renderedBuffer = buf; fire(me, ev); res(buf);
      });
    },
    resume: function () { return Promise.reject(domErr("InvalidStateError", "cannot resume an offline context that has not been suspended")); },
    suspend: function () { notBuilt("an OfflineAudioContext's suspend is not built"); return new Promise(function () {}); }
  }));

  // ---- audio elements (<audio>, new Audio()): the file is fetched and decoded by the engine
  function isMedia(el) { return !!el && el.nodeType === 1 && (el.localName === "audio" || el.localName === "video"); }
  function mediaEl(id) { var w = mediaAll[id]; return w ? w.deref() || null : null; }
  function mediaOf(el) {
    var m = el._media; if (m) return m;
    // st: 0 nothing loaded, 1 loading, 2 ready, 3 failed
    m = { id: amediaSeq++, st: 0, dur: NaN, paused: true, ended: false, vol: 1, muted: el.hasAttribute("muted"), rate: 1, t0: 0, want: [], err: null, src: null, seq: 0, node: null };
    Object.defineProperty(el, "_media", { value: m, writable: true, configurable: true });
    ah("mn " + m.id); if (m.muted) ah("mc " + m.id + " vol 1 1"); if (el.hasAttribute("loop")) ah("mc " + m.id + " loop 1");
    mediaAll[m.id] = typeof WeakRef === "function" ? new WeakRef(el) : { deref: function () { return el; } };
    if (audioGone) audioGone.register(el, "mc " + m.id + " drop");
    return m;
  }
  function canPlay(type) { var t = String(type || "").toLowerCase().split(";")[0].trim(); return t === "audio/wav" || t === "audio/wave" || t === "audio/x-wav" || t === "audio/vnd.wave" ? "maybe" : ""; }
  function mediaSrc(el) {
    var s = el.getAttribute("src"); if (s) return s;
    for (var i = 0; i < el.childNodes.length; i++) { var k = el.childNodes[i]; if (k.nodeType === 1 && k.localName === "source" && k.getAttribute("src") && (!k.getAttribute("type") || canPlay(k.getAttribute("type")))) return k.getAttribute("src"); }
    return "";
  }
  function mediaSay(el, type) { setTimer(function () { el.dispatchEvent(new Event(type)); }, 0, false); }
  function mediaFail(el, msg) {
    var m = el._media; m.st = 3; m.err = { code: 4, message: String(msg || ""), MEDIA_ERR_ABORTED: 1, MEDIA_ERR_NETWORK: 2, MEDIA_ERR_DECODE: 3, MEDIA_ERR_SRC_NOT_SUPPORTED: 4 };
    log("sound: " + String(m.src).slice(0, 120) + ": " + m.err.message); delete mediaLive[m.id]; mediaSay(el, "error");
    var w = m.want; m.want = []; w.forEach(function (p) { p.no(domErr("NotSupportedError", "Failed to load because no supported source was found.")); });
  }
  // playing begins now; "playing" and the play() promises' keeping follow as one task, as in a browser
  function mediaStart(el) {
    var m = el._media; ah("mc " + m.id + " play"); m.ended = false; mediaLive[m.id] = el; audioWatch();
    setTimer(function () { el.dispatchEvent(new Event("playing")); var w = m.want; m.want = []; w.forEach(function (p) { p.ok(undefined); }); }, 0, false);
  }
  function mediaLoad(el) {
    var m = mediaOf(el), src = mediaSrc(el), seq = ++m.seq;
    ah("mc " + m.id + " unload"); m.st = 0; m.dur = NaN; m.ended = false; m.err = null; m.src = src; m.t0 = 0;
    if (!src) return;
    if (el.localName === "video") { m.st = 3; notBuilt("video is not built: a <video> does not play"); return; }
    m.st = 1; mediaLive[m.id] = el; mediaSay(el, "loadstart");
    var done = function (j) {
      if (seq !== m.seq) return; var r; try { r = JSON.parse(j); } catch (e) { r = null; }
      if (!r || !r.ok) { mediaFail(el, r && r.error ? r.error : "the sound could not be read"); return; }
      m.st = 2; m.dur = +r.duration; ["durationchange", "loadedmetadata", "loadeddata", "canplay", "canplaythrough"].forEach(function (t) { mediaSay(el, t); });
      if (m.t0) ah("mc " + m.id + " seek " + m.t0);
      // (an element told to play before its file was there starts once those events are out)
      if (!m.paused) setTimer(function () { if (seq === m.seq && m.st === 2 && !m.paused) mediaStart(el); }, 0, false); else delete mediaLive[m.id];
    };
    var dm = /^data:([^,]*),/i.exec(src);
    if (dm || blobUrls[src]) {
      Promise.resolve().then(function () {
        var u;
        if (blobUrls[src]) u = blobUrls[src]._u;
        else { var body = src.slice(dm[0].length), bin = /;base64$/i.test(dm[1]) ? atob(body) : decodeURIComponent(body); u = new Uint8Array(bin.length); for (var i = 0; i < bin.length; i++) u[i] = bin.charCodeAt(i) & 255; }
        var r = ah("md " + m.id, u); done(typeof r === "string" ? r : "");
      });
      return;
    }
    // a kind the engine does not decode yet, told by the address's ending: not fetched to find that out
    var kind = /\.(mp3|ogg|oga|opus|m4a|aac|flac|weba|webm|mp4)(?:[?#]|$)/i.exec(src);
    if (kind) { Promise.resolve().then(function () { if (seq === m.seq) mediaFail(el, kind[1].toLowerCase() + " sound is not built yet (WAV plays)"); }); return; }
    var id = String(reqSeq++);
    pending[id] = { ok: function (r) { if (r.status >= 200 && r.status < 300) done(r._text()); else if (seq === m.seq) mediaFail(el, "the file was not there (" + r.status + ")"); }, no: function (e) { if (seq === m.seq) mediaFail(el, e && e.message ? e.message : "the file could not be fetched"); } };
    out.requests.push({ id: id, method: "GET", url: resolve(src), enc: "none", body: "", headers: {}, sink: "m" + m.id });
  }
  EP.play = function () {
    var el = this;
    if (!isMedia(el)) return Promise.reject(new TypeError("play() is for audio and video elements"));
    var m = mediaOf(el);
    return new Promise(function (ok, no) {
      if (m.st === 0 || m.st === 3 || mediaSrc(el) !== m.src) mediaLoad(el);
      if (m.st === 0 || m.st === 3) { no(domErr("NotSupportedError", el.localName === "video" ? "video is not built on this device" : "The element has no supported sources.")); return; }
      m.want.push({ ok: ok, no: no });
      if (m.paused) { m.paused = false; mediaSay(el, "play"); }
      if (m.st === 2) mediaStart(el);
    });
  };
  EP.pause = function () {
    if (!isMedia(this)) return; var m = mediaOf(this), w = m.want; m.want = [];
    w.forEach(function (p) { p.no(domErr("AbortError", "The play() request was interrupted by a call to pause().")); });
    if (m.paused) return;
    ah("mc " + m.id + " pause"); m.paused = true; if (m.st !== 1) delete mediaLive[m.id]; mediaSay(this, "timeupdate"); mediaSay(this, "pause");
  };
  EP.load = function () { if (isMedia(this)) { var m = mediaOf(this); m.paused = true; mediaLoad(this); } };
  EP.canPlayType = function (t) { return this.localName === "audio" ? canPlay(t) : ""; };
  EP.fastSeek = function (t) { this.currentTime = t; };
  // a media element's own properties (on any other element the same names are plain properties)
  function mediaProp(name, get, set) {
    Object.defineProperty(EP, name, { configurable: true,
      get: function () { return isMedia(this) ? get.call(this, mediaOf(this)) : this["_p_" + name]; },
      set: function (v) { if (!isMedia(this)) this["_p_" + name] = v; else if (set) set.call(this, mediaOf(this), v); } });
  }
  function timeRanges(a, b) { return { length: b > a ? 1 : 0, start: function () { return a; }, end: function () { return b; } }; }
  mediaProp("currentTime", function (m) { if (m.st !== 2) return m.t0; var r = ah("mg " + m.id); return typeof r === "string" ? +r.split(" ")[0] || 0 : m.t0; },
    function (m, v) { v = Math.max(0, finite(v, "double")); m.t0 = v; if (m.st === 2) { ah("mc " + m.id + " seek " + v); m.ended = false; mediaSay(this, "seeking"); mediaSay(this, "timeupdate"); mediaSay(this, "seeked"); } });
  mediaProp("duration", function (m) { return m.dur; });
  mediaProp("paused", function (m) { return m.paused; });
  mediaProp("ended", function (m) { return m.ended; });
  mediaProp("seeking", function () { return false; });
  mediaProp("error", function (m) { return m.err; });
  mediaProp("readyState", function (m) { return m.st === 2 ? 4 : 0; });
  mediaProp("networkState", function (m) { return m.st === 1 ? 2 : m.st === 3 ? 3 : m.st === 2 ? 1 : 0; });
  mediaProp("currentSrc", function (m) { return m.src ? (/^(data|blob):/i.test(m.src) ? m.src : new URLish(resolve(m.src)).href) : ""; });
  mediaProp("buffered", function (m) { return timeRanges(0, m.st === 2 ? m.dur : 0); });
  mediaProp("seekable", function (m) { return timeRanges(0, m.st === 2 ? m.dur : 0); });
  mediaProp("played", function (m) { return timeRanges(0, 0); });
  mediaProp("volume", function (m) { return m.vol; }, function (m, v) {
    v = finite(v, "double"); if (v < 0 || v > 1) throw domErr("IndexSizeError", "Failed to set the 'volume' property on 'HTMLMediaElement': The volume provided (" + v + ") is outside the range [0, 1].");
    m.vol = v; ah("mc " + m.id + " vol " + v + " " + (m.muted ? 1 : 0)); mediaSay(this, "volumechange"); });
  mediaProp("playbackRate", function (m) { return m.rate; }, function (m, v) { v = finite(v, "double"); m.rate = v; ah("mc " + m.id + " rate " + v); if (v !== 1) notBuilt("an audio element's playbackRate: it plays faster or slower, and its pitch moves with it"); mediaSay(this, "ratechange"); });
  mediaProp("defaultPlaybackRate", function (m) { return m.drate === undefined ? 1 : m.drate; }, function (m, v) { m.drate = finite(v, "double"); });
  mediaProp("preservesPitch", function () { return true; }, function () {});
  mediaProp("defaultMuted", function () { return this.hasAttribute("muted"); }, function (m, v) { this.toggleAttribute("muted", !!v); });
  (function () {
    var muted0 = Object.getOwnPropertyDescriptor(EP, "muted"), set0 = EP.setAttribute, rem0 = EP.removeAttribute;
    Object.defineProperty(EP, "muted", { configurable: true,
      get: function () { return isMedia(this) ? mediaOf(this).muted : muted0.get.call(this); },
      set: function (v) { if (!isMedia(this)) { muted0.set.call(this, v); return; } var m = mediaOf(this); m.muted = !!v; ah("mc " + m.id + " vol " + m.vol + " " + (m.muted ? 1 : 0)); mediaSay(this, "volumechange"); } });
    // a new address loads; the loop attribute is the element's looping
    EP.setAttribute = function (n, v) {
      set0.call(this, n, v);
      if (this.localName === "audio" || this.localName === "video") { var k = String(n).toLowerCase(); if (k === "src") mediaLoad(this); else if (k === "loop") ah("mc " + mediaOf(this).id + " loop 1"); }
    };
    EP.removeAttribute = function (n) {
      rem0.call(this, n);
      if ((this.localName === "audio" || this.localName === "video") && String(n).toLowerCase() === "loop") ah("mc " + mediaOf(this).id + " loop 0");
    };
  })();
  function AudioCtor(src) { var a = new Element("audio"); a.setAttribute("preload", "auto"); if (src !== undefined && src !== null) a.setAttribute("src", String(src)); return a; }
  function tagClass(name, test) { var f = function () { throw new TypeError("Illegal constructor"); }; Object.defineProperty(f, "name", { value: name }); Object.defineProperty(f, Symbol.hasInstance, { value: function (o) { return !!o && o.nodeType === 1 && test(o); } }); return f; }
  // the page's own <audio> elements: those that play by themselves start, the others load
  function mediaAtLoad() {
    doc.querySelectorAll("audio").forEach(function (el) {
      if (el.hasAttribute("autoplay")) { var p = el.play(); if (p && p.catch) p.catch(function () {}); }
      else if ((el.getAttribute("preload") || "").toLowerCase() !== "none" && mediaSrc(el)) mediaLoad(el);
    });
  }

  // an object with nothing behind it: any call, any property, any chain, and nothing happens
  function hole() {
    return new Proxy(function () {}, {
      get: function (t, k) {
        if (k === "then") return undefined;
        if (k === Symbol.toPrimitive) return function () { return 0; };
        if (k === "currentTime" || k === "length" || k === "value" || k === "duration") return 0;
        if (k === "state") return "running";
        if (k === "paused") return true;
        return hole();
      },
      set: function () { return true; }, apply: function () { return hole(); }, construct: function () { return hole(); }
    });
  }
  // a socket on a device with no network for it: it says it is closed, once, and stays so
  function deadSocket(url) {
    var me = this; me.url = String(url || ""); me.readyState = 3; me.CONNECTING = 0; me.OPEN = 1; me.CLOSING = 2; me.CLOSED = 3;
    me.send = function () {}; me.close = function () {};
    me.addEventListener = Node.prototype.addEventListener; me.removeEventListener = Node.prototype.removeEventListener;
    setTimer(function () { fire(me, new Event("error")); fire(me, new Event("close")); }, 0, false);
  }
  var vw = 615, vh = 985;
  function install(url) {
    out = { requests: [], nav: null, alerts: [], log: [], pick: null, focus: null };
    geo = { sc: geo.sc, r: {}, s: {}, sy: 0, h: 0, n: 0 }; scrollReq = []; clipOut = null; selected = null; selText = ""; roList = []; ptr = { el: null, cap: null, taken: false, down: false }; wantsPtr = false;
    heard = {}; heardSy = 0; shEl = swEl = null; shVal = swVal = 0; pendView = []; blind = false;
    doc = new Document();
    win = { nodeType: 0, childNodes: [], addEventListener: Node.prototype.addEventListener, removeEventListener: Node.prototype.removeEventListener };
    var loc = new URLish(url || "/");
    var location = {
      get href() { return loc.href; }, set href(v) { out.nav = resolve(v); },
      get pathname() { return loc.pathname; }, get search() { return loc.search; }, get hash() { return loc.hash; },
      get origin() { return loc.origin; }, get host() { return loc.host; }, get hostname() { return loc.hostname; }, get protocol() { return loc.protocol; },
      assign: function (v) { out.nav = resolve(v); }, replace: function (v) { out.nav = resolve(v); }, reload: function () { out.nav = loc.pathname + loc.search; },
      toString: function () { return loc.href; }
    };
    var api = {
      document: doc, window: null, self: null, globalThis: G, location: location,
      history: { length: 1, state: null, pushState: function () {}, replaceState: function () {}, back: function () { out.nav = "__back"; }, go: function () {} },
      navigator: { userAgent: "HOM3OS HOM3Deck (hom3 engine)", maxTouchPoints: 5, language: "en", languages: ["en"], onLine: true, 
        // the engine's own clipboard: what a page copies can be pasted into a field (Ctrl+V)
        clipboard: { writeText: function (t) { clipText = String(t == null ? "" : t); clipOut = clipText; return Promise.resolve(); }, readText: function () { return Promise.resolve(clipText); } },
        // no camera and no microphone on this device: a page that asks is told so, as a browser tells it
        mediaDevices: { getUserMedia: function () { return Promise.reject(notFound("no camera or microphone on this device")); }, enumerateDevices: function () { return Promise.resolve([]); }, addEventListener: function () {}, removeEventListener: function () {} },
        vibrate: function () { return false; }, hardwareConcurrency: 4, platform: "HOM3OS", vendor: "", cookieEnabled: true },
      localStorage: storage, sessionStorage: sessionStore,
      setTimeout: function (f, ms) { return setTimer(f, ms, false, Array.prototype.slice.call(arguments, 2)); },
      setInterval: function (f, ms) { return setTimer(f, ms, true, Array.prototype.slice.call(arguments, 2)); },
      clearTimeout: clearTimer, clearInterval: clearTimer,
      // every 16 ms by the page's clock (the engine's own frame time): when the screen is slower,
      // the frames that fell due are run in the same turn (four at most), so a game counted in
      // frames keeps its speed
      // (a page that draws in 3D gets one animation frame a turn, as a browser gives one a screen frame:
      // frames that fell behind are not made up, each would be a whole picture drawn for nothing)
      requestAnimationFrame: function (f) { var at = glLive ? clock + 16 : Math.max((runAt >= 0 ? runAt : clock) + 16, clock - 50); var id = timerSeq++; timers.push({ id: id, fn: function () { f(at); }, at: at, every: 0, args: [] }); return id; }, cancelAnimationFrame: clearTimer,
      queueMicrotask: function (f) { Promise.resolve().then(f); },
      fetch: fetchImpl, FormData: FormData, URLSearchParams: URLSearchParams, Headers: Headers, Response: Response,
      URL: Object.assign(function (u, base) {
        u = String(u && u.href ? u.href : u);
        if (base && !/^https?:\/\//.test(u) && u[0] !== "/") { var b = new URLish(resolve(String(base && base.href ? base.href : base))); u = b.pathname.replace(/[^\/]*$/, "") + u; }
        return new URLish(/^https?:\/\//.test(u) ? u : resolve(u));
      }, {
        // a blob's address, for an audio element to play (nothing else on a page can show a blob yet)
        createObjectURL: function (b) { if (!(b instanceof Blob)) throw new TypeError("Failed to execute 'createObjectURL' on 'URL': the object is not a Blob."); var u = "blob:h3/" + blobSeq++; blobUrls[u] = b; return u; },
        revokeObjectURL: function (u) { delete blobUrls[u]; }
      }),
      Request: Request, MutationObserver: MutationObserver, IntersectionObserver: IntersectionObserver, ResizeObserver: ResizeObserver,
      XMLHttpRequest: XMLHttpRequest, DOMParser: DOMParser, atob: atob, btoa: btoa, TextEncoder: TextEncoder, TextDecoder: TextDecoder,
      structuredClone: function (o) { return o === undefined ? undefined : JSON.parse(JSON.stringify(o)); },
      performance: { now: function () { return clock; }, mark: function () {}, measure: function () {} },
      crypto: { getRandomValues: function (a) { for (var i = 0; i < a.length; i++) a[i] = Math.floor(Math.random() * 256); return a; },
        randomUUID: function () { return "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx".replace(/[xy]/g, function (c) { var r = Math.random() * 16 | 0; return (c === "x" ? r : (r & 3 | 8)).toString(16); }); } },
      requestIdleCallback: function (f) { return setTimer(function () { f({ didTimeout: false, timeRemaining: function () { return 50; } }); }, 1, false); }, cancelIdleCallback: clearTimer,
      getSelection: function () { return { removeAllRanges: function () { selText = ""; }, addRange: function (r) { selText = r && r._text ? r._text() : ""; selected = null; }, selectAllChildren: function (n) { selText = n ? n.textContent : ""; selected = null; }, toString: function () { return selText; }, get rangeCount() { return selText ? 1 : 0; } }; },
      CSS: { escape: function (x) { return String(x).replace(/([^\w-])/g, "\\$1"); }, supports: function () { return false; } },
      customElements: { define: function () {}, get: function () { return undefined; }, whenDefined: function () { return Promise.resolve(); } },
      Event: Event, CustomEvent: CustomEvent, KeyboardEvent: UIEvent, MouseEvent: UIEvent, PointerEvent: UIEvent, InputEvent: UIEvent, UIEvent: UIEvent, FocusEvent: UIEvent, WheelEvent: UIEvent,
      Node: Node, Element: Element, HTMLElement: Element, Text: Text, DocumentFragment: Fragment,
      alert: function (m) { out.alerts.push(String(m)); }, confirm: function (m) { out.alerts.push(String(m)); return true; }, prompt: function (m, d) { return d == null ? null : String(d); },
      console: { log: log, info: log, warn: log, error: log, debug: function () {} },
      getComputedStyle: function (el) { return el.style; },
      matchMedia: function (q) {
        // width and height conditions against this screen's page (CSS px); the rest: no
        var ok = true, any = false;
        String(q).toLowerCase().replace(/\(\s*(min|max)-(width|height)\s*:\s*([\d.]+)px\s*\)/g, function (m, mm, dim, n) {
          any = true; var have = dim === "width" ? vw : vh; if (mm === "min" ? have < +n : have > +n) ok = false; return m; });
        if (/prefers-color-scheme\s*:\s*dark/.test(String(q))) any = true;
        // this screen is touched, and it cannot animate a page's decoration: say so, as the
        // stylesheet reading does, so pages turn their own background motion off
        if (/prefers-reduced-motion\s*:\s*reduce/.test(String(q)) || /\b(any-)?pointer\s*:\s*coarse/.test(String(q)) || /\b(any-)?hover\s*:\s*none/.test(String(q))) any = true;
        if (/prefers-reduced-motion\s*:\s*no-preference/.test(String(q)) || /\b(any-)?pointer\s*:\s*fine/.test(String(q)) || /\b(any-)?hover\s*:\s*hover/.test(String(q))) ok = false;
        if (/orientation\s*:\s*(portrait|landscape)/.test(String(q))) { any = true; if ((/portrait/.test(String(q))) !== (vh >= vw)) ok = false; }
        return { matches: any && ok, media: String(q), addEventListener: function () {}, removeEventListener: function () {}, addListener: function () {}, removeListener: function () {} };
      },
      innerWidth: vw, innerHeight: vh, outerWidth: vw, outerHeight: vh, devicePixelRatio: 1.3,
      scrollTo: function (a, b) { var q = scrollArgs(a, b); setScroll(doc.documentElement, null, q[1] == null ? null : +q[1]); },
      scrollBy: function (a, b) { var q = scrollArgs(a, b); if (q[1] != null) setScroll(doc.documentElement, null, geo.sy + (+q[1] || 0)); },
      scrollX: 0, pageXOffset: 0,
      screen: { width: vw, height: vh, availWidth: vw, availHeight: vh, orientation: { type: vh >= vw ? "portrait-primary" : "landscape-primary", angle: 0, addEventListener: function () {} } },
      visualViewport: { width: vw, height: vh, scale: 1, offsetTop: 0, offsetLeft: 0, addEventListener: function () {}, removeEventListener: function () {} },
      File: FileRef, Blob: Blob,
      // sound: Web Audio and audio elements, rendered by the engine's mixer (the sound section above)
      AudioContext: AudioContext, webkitAudioContext: AudioContext, OfflineAudioContext: OfflineAudioContext, webkitOfflineAudioContext: OfflineAudioContext, BaseAudioContext: BaseCtx,
      Audio: AudioCtor, HTMLAudioElement: tagClass("HTMLAudioElement", function (o) { return o.localName === "audio"; }), HTMLMediaElement: tagClass("HTMLMediaElement", isMedia),
      AudioNode: ANode, AudioParam: AudioParam, AudioBuffer: AudioBuffer, PeriodicWave: PeriodicWave, AudioListener: AudioListener, AudioDestinationNode: DestNode,
      GainNode: GainNode, OscillatorNode: OscillatorNode, ConstantSourceNode: ConstantSourceNode, AudioBufferSourceNode: AudioBufferSourceNode, BiquadFilterNode: BiquadFilterNode,
      DelayNode: DelayNode, StereoPannerNode: StereoPannerNode, WaveShaperNode: WaveShaperNode, DynamicsCompressorNode: DynamicsCompressorNode, ConvolverNode: ConvolverNode,
      ChannelSplitterNode: ChannelSplitterNode, ChannelMergerNode: ChannelMergerNode, AnalyserNode: AnalyserNode, MediaElementAudioSourceNode: MediaElementAudioSourceNode,
      PannerNode: PannerNode, IIRFilterNode: IIRFilterNode, ScriptProcessorNode: ScriptProcessorNode, MediaStreamAudioSourceNode: MediaStreamAudioSourceNode,
      MediaStreamAudioDestinationNode: MediaStreamAudioDestinationNode, AudioWorkletNode: AudioWorkletNode,
      // speech, sockets and notices: nothing behind them on this device, and nothing fails for it
      speechSynthesis: hole(), SpeechSynthesisUtterance: function () {},
      Notification: Object.assign(function () {}, { permission: "denied", requestPermission: function () { return Promise.resolve("denied"); } }),
      WebSocket: deadSocket, EventSource: deadSocket,
      Image: function () { var im = new Element("img"); Object.defineProperty(im, "src", { get: function () { return im.getAttribute("src") || ""; },
        set: function (v) { im.setAttribute("src", v); setTimer(function () { fire(im, new Event("load")); }, 0, false); } }); return im; },
      open: function (u) { if (u) out.nav = resolve(u); return null; }, close: function () {}, focus: function () {}, blur: function () {}, print: function () {},
      addEventListener: function (t, f, o) { win.addEventListener(t, f, o); }, removeEventListener: function (t, f) { win.removeEventListener(t, f); },
      dispatchEvent: function (e) { e.target = e.target || win; fire(win, e); return !e.defaultPrevented; },
      htmx: undefined
    };
    // a host that keeps a getter of its own for a name (node's navigator) still gets the page's
    Object.keys(api).forEach(function (k) {
      try { G[k] = api[k]; } catch (e) {}
      if (G[k] !== api[k]) { try { Object.defineProperty(G, k, { value: api[k], writable: true, configurable: true }); } catch (e) {} }
    });
    // how far the page is scrolled is read live (the engine tells after every layout and scroll)
    ["scrollY", "pageYOffset"].forEach(function (k) { try { Object.defineProperty(G, k, { get: function () { return geo.sy; }, set: function () {}, configurable: true }); } catch (e) {} });
    G.window = G; G.self = G;
  }

  // A script the page adds while it runs (document.createElement("script"), then appended): a
  // browser runs it there and then, a file once it has arrived, and tells the script element
  // (load, or error). Pages load the rest of their code this way. Scripts that arrive as markup
  // (innerHTML) do not run, as in a browser.
  function runAdded(root) {
    var list = root.localName === "script" ? [root] : qsa(root, "script", false);
    list.forEach(function (s) {
      if (s._ran || s._parsed) return; s._ran = true;
      var type = (s.getAttribute("type") || "").toLowerCase();
      if (type && type.indexOf("javascript") < 0 && type !== "module") return;
      var src = s.getAttribute("src") || (typeof s.src === "string" ? s.src : "");
      if (!src) { var code = s.textContent; if (code) { try { (0, eval)(code); } catch (e) { err("a script the page added", e); } } return; }
      if (/htmx/i.test(src)) { installHtmx(); s.dispatchEvent(new Event("load")); return; }
      fetchImpl(src).then(function (r) { if (!r.ok) throw new Error("status " + r.status); return r.text(); })
        .then(function (code) { curScript = src; try { (0, eval)(code); } catch (e) { err(src, e); } curScript = ""; s.dispatchEvent(new Event("load")); },
              function () { log("script not available here: " + src); s.dispatchEvent(new Event("error")); });
    });
  }

  function runScripts(srcCode) {
    var inlineNo = 0;
    // a script file marked defer (or a module) runs after the page's other scripts, in order,
    // as a browser runs it once the page is read
    var all = Array.prototype.slice.call(doc.querySelectorAll("script"));
    function late(q) { return !!q.getAttribute("src") && (q.hasAttribute("defer") || (q.getAttribute("type") || "").toLowerCase() === "module") && !q.hasAttribute("async"); }
    all.filter(function (q) { return !late(q); }).concat(all.filter(late)).forEach(function (s) {
      s._ran = true;
      var type = (s.getAttribute("type") || "").toLowerCase();
      if (type && type.indexOf("javascript") < 0 && type !== "module") return; // application/json and the like are data
      var src = s.getAttribute("src");
      if (src && /htmx/i.test(src)) { installHtmx(); return; } // the engine's own htmx (the app's CDN copy never loads here)
      var code = src ? srcCode[resolve(src)] || srcCode[src] : s.textContent;
      if (!src) inlineNo++;
      if (!code) { if (src) log("script not available here: " + src); return; }
      curScript = src || "(the page)";
      try { (0, eval)(code); } catch (e) { err(src || ("inline script " + inlineNo + " of the page"), e); }
      curScript = "";
    });
  }

  function state() {
    var s = { requests: out.requests, nav: out.nav, alerts: out.alerts, log: out.log, pick: out.pick, focus: out.focus };
    if (scrollReq.length) { s.scroll = scrollReq; scrollReq = []; }
    if (clipOut != null) { s.clip = clipOut; clipOut = null; }
    if (wantsPtr) s.ptr = 1;
    if (storeDirty) { storeDirty = false; var st1 = JSON.stringify(store); if (st1.length <= 200000) s.store = st1; else log("local storage is over 200 kB: not kept"); }
    if (sessDirty) { sessDirty = false; var st2 = JSON.stringify(sess); if (st2.length <= 200000) s.session = st2; }
    // a canvas whose drawing the engine has not shown for a while stops recording (a layer
    // behind the page, a hidden one); every so often it is heard again in case it is shown now
    stateNo++;
    if (stateNo % 120 === 0) canvases.forEach(function (c) { if (c._mute) { c._mute = false; c._idle = 20; } });
    if (cvDirty) {
      // what each canvas on the page drew since last asked, for the engine's game frame; whether
      // the page listens for keys (the frame then shows its pad where there is no keyboard)
      cvDirty = false;
      var heard = [win, doc, doc.body].some(function (o) { var L = o && o._ls; return !!L && ["keydown", "keyup", "keypress"].some(function (t) { return (L[t] || []).some(padListener); }); });
      // a canvas that takes a finger itself (taps, drags) is played by touch: no pad over it
      var touched = function (c) { var L = c._ls; return !!L && ["pointerdown", "mousedown", "touchstart", "click"].some(function (t) { return (L[t] || []).length > 0; }); };
      var drawn = [];
      canvases.forEach(function (c) {
        var q = c._pend; c._pend = [];
        if (!q || !q.length) return;
        if (c._gl) {
          // a 3D canvas's calls all reach the engine, shown or not (they make its state); the
          // frame ends where the page stopped drawing
          if (c._gldrew) { q.push("pr"); c._gldrew = false; }
          if (!c._jid) { c._jid = String(nextId++); byJid[c._jid] = c; }
          if (c.isConnected && c.getAttribute("data-cv") !== c._jid) c.setAttribute("data-cv", c._jid);
          drawn.push({ j: c._jid, w: c.width, h: c.height, k: heard && !touched(c) ? 1 : 0, g: 1, c: q.join("\n") });
          return;
        }
        if (!c.isConnected) return;
        if (!c._live) { c._idle = (c._idle || 0) + 1; if (c._idle > 30) { c._mute = true; return; } }
        if (!c._jid) { c._jid = String(nextId++); byJid[c._jid] = c; }
        if (c.getAttribute("data-cv") !== c._jid) c.setAttribute("data-cv", c._jid);
        drawn.push({ j: c._jid, w: c.width, h: c.height, k: heard && !touched(c) ? 1 : 0, c: q.join("\n") });
      });
      if (drawn.length) s.cv = drawn;
    }
    var t = timers.length ? Math.min.apply(null, timers.map(function (x) { return x.at; })) : null; s.next = t;
    if (isDirty) {
      var h = "<!doctype html>" + ser(doc, true); if (h !== lastHtml) { s.html = h; lastHtml = h; }
      // the page's frames, each with the address of its page (resolved: this device's own
      // pages are paths), told when they change; the engine shows each in its box
      var fr = [];
      doc.querySelectorAll("iframe").forEach(function (f) { if (f._jid && f.isConnected && fr.length < 8) fr.push(["f" + f._jid, resolve(f.getAttribute("src") || "")]); });
      var fj = JSON.stringify(fr); if (fj !== lastFrames) { s.frames = fr; lastFrames = fj; }
      isDirty = false;
    }
    out = { requests: [], nav: null, alerts: [], log: [], pick: null, focus: null };
    return JSON.stringify(s);
  }

  // ---------------------------------------------------------------- observers
  var observers = [];
  function MutationObserver(cb) { this.cb = cb; this.specs = []; this.records = []; }
  MutationObserver.prototype = {
    observe: function (target, o) { o = o || {}; this.specs.push({ t: target, o: o }); if (observers.indexOf(this) < 0) observers.push(this); },
    disconnect: function () { this.specs = []; this.records = []; var i = observers.indexOf(this); if (i >= 0) observers.splice(i, 1); },
    takeRecords: function () { var r = this.records; this.records = []; return r; }
  };
  var moQueued = false;
  function mutated(r) {
    var rec = { type: r.type, target: r.target, addedNodes: r.addedNodes || [], removedNodes: r.removedNodes || [], attributeName: r.attributeName || null, oldValue: r.oldValue === undefined ? null : r.oldValue, previousSibling: null, nextSibling: null };
    observers.forEach(function (mo) {
      for (var i = 0; i < mo.specs.length; i++) {
        var sp = mo.specs[i], o = sp.o, on = sp.t === r.target || (o.subtree && sp.t.contains && sp.t.contains(r.target));
        var kind = r.type === "childList" ? o.childList : (r.type === "attributes" ? (o.attributes || o.attributeFilter) : (o.characterData));
        if (r.type === "attributes" && o.attributeFilter && o.attributeFilter.indexOf(r.attributeName) < 0) kind = false;
        if (on && kind) { mo.records.push(rec); if (!moQueued) { moQueued = true; Promise.resolve().then(flushObservers); } break; }
      }
    });
  }
  // an observer that changes what it watches would run forever (in a browser too): within one call
  // from the engine, deliveries stop after MO_MAX and the page's log says so once
  var moTurn = 0, MO_MAX = 200, moSaid = false;
  function flushObservers() {
    moQueued = false;
    if (++moTurn > MO_MAX) { observers.forEach(function (mo) { mo.records = []; }); if (!moSaid) { moSaid = true; log("a MutationObserver kept changing what it watches; its deliveries stopped for this turn"); } return; }
    observers.slice().forEach(function (mo) { if (!mo.records.length) return; var r = mo.records; mo.records = []; try { mo.cb.call(mo, r, mo); } catch (e) { err("MutationObserver", e); } });
  }
  // everything is in view on this screen: an observed element is reported intersecting once
  function IntersectionObserver(cb) { this.cb = cb; }
  IntersectionObserver.prototype = {
    observe: function (el) { var self = this; Promise.resolve().then(function () { try { self.cb.call(self, [{ target: el, isIntersecting: true, intersectionRatio: 1, boundingClientRect: el.getBoundingClientRect(), time: clock }], self); } catch (e) { err("IntersectionObserver", e); } }); },
    unobserve: function () {}, disconnect: function () {}, takeRecords: function () { return []; }
  };
  // a box's size as the engine's layout has it: told when first watched and whenever a later
  // layout makes it another size
  function ResizeObserver(cb) { this.cb = cb; this.els = []; this.seen = []; roList.push(this); }
  ResizeObserver.prototype = {
    observe: function (el) { if (!el || this.els.indexOf(el) >= 0) return; this.els.push(el); this.seen.push(null); if (geo.n) setTimer(roRun, 0, false); },
    unobserve: function (el) { var i = this.els.indexOf(el); if (i >= 0) { this.els.splice(i, 1); this.seen.splice(i, 1); } },
    disconnect: function () { this.els = []; this.seen = []; }
  };
  function roRun() {
    roList.forEach(function (ro) {
      var es = [];
      for (var i = 0; i < ro.els.length; i++) {
        var el = ro.els[i], r = rectOf(el), k = r.width + "x" + r.height;
        if (ro.seen[i] === k) continue;
        ro.seen[i] = k;
        var cr = { x: 0, y: 0, top: 0, left: 0, width: r.width, height: r.height, right: r.width, bottom: r.height };
        es.push({ target: el, contentRect: cr, borderBoxSize: [{ inlineSize: r.width, blockSize: r.height }], contentBoxSize: [{ inlineSize: r.width, blockSize: r.height }] });
      }
      if (es.length) { try { ro.cb.call(ro, es, ro); } catch (e) { err("ResizeObserver", e); } }
    });
  }

  // ---------------------------------------------------------------- XMLHttpRequest over fetch
  function XMLHttpRequest() { this.readyState = 0; this.status = 0; this.statusText = ""; this.responseText = ""; this.response = ""; this.responseType = ""; this._h = {}; this.upload = { addEventListener: function () {}, onprogress: null }; this.withCredentials = false; this.timeout = 0; }
  XMLHttpRequest.UNSENT = 0; XMLHttpRequest.OPENED = 1; XMLHttpRequest.DONE = 4;
  XMLHttpRequest.prototype = {
    open: function (m, u) { this._m = String(m || "GET").toUpperCase(); this._u = String(u && u.href ? u.href : u); this.readyState = 1; },
    setRequestHeader: function (k, v) { this._h[k] = String(v); },
    getResponseHeader: function (k) { return this._rh ? this._rh.get(k) : null; },
    getAllResponseHeaders: function () { var h = this._rh ? this._rh._h : {}; return Object.keys(h).map(function (k) { return k + ": " + h[k]; }).join("\r\n"); },
    overrideMimeType: function () {}, abort: function () { this._aborted = true; },
    addEventListener: Node.prototype.addEventListener, removeEventListener: Node.prototype.removeEventListener,
    send: function (body) {
      var x = this;
      fetchImpl(x._u, { method: x._m, headers: x._h, body: body == null ? undefined : body }).then(function (r) {
        if (x._aborted) return;
        x._rh = r.headers; x.status = r.status; x.statusText = r.statusText; x.responseURL = x._u;
        if (x.responseType === "arraybuffer" || x.responseType === "blob") {
          // a file asked for as bytes (a sound to decode)
          var ab = null; try { ab = r._bytes().slice(0); } catch (e) { ab = null; }
          x.responseText = ""; x.response = ab && x.responseType === "blob" ? new Blob([ab], { type: r.headers.get("content-type") || "" }) : ab;
        } else {
          x.responseText = r._text();
          x.response = x.responseType === "json" ? (function () { try { return JSON.parse(x.responseText); } catch (e) { return null; } })() : x.responseText;
        }
        x.readyState = 4; fire(x, new Event("readystatechange")); fire(x, new Event("load")); fire(x, new Event("loadend"));
      }, function () { x.readyState = 4; x.status = 0; fire(x, new Event("readystatechange")); fire(x, new Event("error")); fire(x, new Event("loadend")); });
    }
  };
  function DOMParser() {}
  DOMParser.prototype.parseFromString = function (h) { var d = new Document(); parseInto(String(h), d); if (!d.querySelector("body")) { var htm = new Element("html"), b = new Element("body"); d.childNodes.slice().forEach(function (c) { b.appendChild(c); }); htm.appendChild(b); d.childNodes = []; d.appendChild(htm); } return d; };
  var B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  function btoa(s) { s = String(s); var o = ""; for (var i = 0; i < s.length; i += 3) { var a = s.charCodeAt(i), b = s.charCodeAt(i + 1), c = s.charCodeAt(i + 2), n = (a << 16) | ((b || 0) << 8) | (c || 0);
    o += B64[(n >> 18) & 63] + B64[(n >> 12) & 63] + (i + 1 < s.length ? B64[(n >> 6) & 63] : "=") + (i + 2 < s.length ? B64[n & 63] : "="); } return o; }
  function atob(s) { s = String(s).replace(/[^A-Za-z0-9+\/]/g, ""); var o = "", bits = 0, acc = 0; for (var i = 0; i < s.length; i++) { acc = (acc << 6) | B64.indexOf(s[i]); bits += 6; if (bits >= 8) { bits -= 8; o += String.fromCharCode((acc >> bits) & 255); } } return o; }
  function TextEncoder() { this.encoding = "utf-8"; }
  TextEncoder.prototype.encode = function (s) { var u = unescape(encodeURIComponent(String(s == null ? "" : s))), a = new Uint8Array(u.length); for (var i = 0; i < u.length; i++) a[i] = u.charCodeAt(i); return a; };
  function TextDecoder() { this.encoding = "utf-8"; }
  TextDecoder.prototype.decode = function (a) { if (!a) return ""; var s = ""; var b = a.buffer ? new Uint8Array(a.buffer, a.byteOffset || 0, a.byteLength) : a; for (var i = 0; i < b.length; i++) s += String.fromCharCode(b[i]); try { return decodeURIComponent(escape(s)); } catch (e) { return s; } };

  // ---------------------------------------------------------------- htmx: the subset the app uses
  function installHtmx() {
    if (G.htmx && G.htmx.__h3) return G.htmx;
    var VERBS = ["get", "post", "put", "patch", "delete"];
    function ha(el, n) { if (!el || el.nodeType !== 1) return null; var v = el.getAttribute(n); return v !== null ? v : el.getAttribute("data-" + n); }
    function owner(el, n) { for (var e = el; e && e.nodeType === 1; e = e.parentNode) if (ha(e, n) !== null) return e; return null; }
    function verbOf(el) { for (var i = 0; i < VERBS.length; i++) { var u = ha(el, "hx-" + VERBS[i]); if (u !== null) return [VERBS[i].toUpperCase(), u]; } return null; }
    function pick(el, spec, dflt) {
      spec = (spec || "").trim();
      if (!spec) return dflt;
      if (spec === "this") return el;
      if (spec.indexOf("closest ") === 0) return el.closest(spec.slice(8).trim());
      if (spec.indexOf("find ") === 0) return el.querySelector(spec.slice(5).trim());
      if (spec === "next") return el.nextElementSibling;
      if (spec === "previous") return el.previousElementSibling;
      if (spec.indexOf("next ") === 0) { var a = spec.slice(5).trim(), n = el.nextElementSibling; while (n && !n.matches(a)) n = n.nextElementSibling; return n; }
      if (spec.indexOf("previous ") === 0) { var b = spec.slice(9).trim(), q = el.previousElementSibling; while (q && !q.matches(b)) q = q.previousElementSibling; return q; }
      if (spec === "body") return doc.body;
      return doc.querySelector(spec);
    }
    function targetOf(el) { var o = owner(el, "hx-target"); return o ? (pick(o, ha(o, "hx-target"), el) || null) : el; }
    function swapOf(el) { var o = owner(el, "hx-swap"); return ((o ? ha(o, "hx-swap") : "") || "innerHTML").trim().split(/\s+/)[0]; }
    function params(el, verb) {
      var p = new URLSearchParams("");
      var form = el.localName === "form" ? el : (verb !== "GET" ? el.closest("form") : null);
      if (form) new FormData(form)._p.forEach(function (x) { p.append(x[0], x[1]); });
      var nm = el.getAttribute && el.getAttribute("name");
      if (nm && (el.localName === "input" || el.localName === "select" || el.localName === "textarea" || el.localName === "button")) {
        var t = (el.getAttribute("type") || "").toLowerCase();
        if (!((t === "checkbox" || t === "radio") && !el.checked)) { p.delete(nm); p.append(nm, el.value); }
      }
      var io = owner(el, "hx-include"), inc = io ? ha(io, "hx-include") : null;
      if (inc) {
        var src = inc === "this" ? [io] : (inc.indexOf("closest ") === 0 ? [el.closest(inc.slice(8).trim())] : doc.querySelectorAll(inc));
        src.forEach(function (n) {
          if (!n) return;
          var list = n.localName === "form" ? new FormData(n)._p : (n.getAttribute("name") ? [[n.getAttribute("name"), n.value]] : new FormData(n)._p);
          list.forEach(function (x) { p.delete(x[0]); p.append(x[0], x[1]); });
        });
      }
      var vo = owner(el, "hx-vals"), vals = vo ? ha(vo, "hx-vals") : null;
      if (vals) {
        try {
          var sv = vals.trim(), js = /^(js|javascript):/.test(sv); if (js) sv = sv.replace(/^(js|javascript):/, "").trim();
          if (sv[0] !== "{") sv = "{" + sv + "}";
          var o = js ? (0, eval)("(" + sv + ")") : JSON.parse(sv);
          Object.keys(o || {}).forEach(function (k) { p.set(k, typeof o[k] === "object" ? JSON.stringify(o[k]) : String(o[k])); });
        } catch (e) { err("hx-vals", e); }
      }
      return p;
    }
    function hxFire(el, name, detail) { var ev = new CustomEvent(name, { bubbles: true, cancelable: true, detail: detail || {} }); ev.target = el; return el.dispatchEvent(ev); }
    function runInline(n) {
      (n.localName === "script" ? [n] : qsa(n, "script", false)).forEach(function (sc) {
        var t = (sc.getAttribute("type") || "").toLowerCase();
        if ((t && t.indexOf("javascript") < 0 && t !== "module") || sc.getAttribute("src")) return;
        try { (0, eval)(sc.textContent); } catch (e) { err("swapped script", e); }
      });
    }
    function swapInto(target, html, style, el) {
      if (!target) return [];
      var frag = new Fragment(); parseInto(String(html), frag);
      frag.childNodes.slice().forEach(function (n) {
        if (n.nodeType !== 1) return; var oob = ha(n, "hx-swap-oob"); if (!oob) return;
        frag.removeChild(n); n.removeAttribute("hx-swap-oob"); n.removeAttribute("data-hx-swap-oob");
        var id = n.getAttribute("id"), old = id ? doc.getElementById(id) : null; if (!old) return;
        var how = oob === "true" ? "outerHTML" : oob.split(":")[0];
        if (how === "outerHTML") { old.parentNode.replaceChild(n, old); process(n); }
        else if (how === "innerHTML") { old.innerHTML = n.innerHTML; process(old); }
        else { old.insertAdjacentHTML(how, n.innerHTML); process(old); }
      });
      var sel = el && ha(el, "hx-select");
      if (sel) { var keep = qsa(frag, sel, false); frag = new Fragment(); keep.forEach(function (k) { frag.appendChild(k); }); }
      var added = frag.childNodes.slice();
      if (style === "outerHTML") { var par = target.parentNode; if (par) { par.insertBefore(frag, target); par.removeChild(target); } }
      else if (style === "beforebegin") { if (target.parentNode) target.parentNode.insertBefore(frag, target); }
      else if (style === "afterbegin") target.insertBefore(frag, target.firstChild);
      else if (style === "beforeend") target.appendChild(frag);
      else if (style === "afterend") { if (target.parentNode) target.parentNode.insertBefore(frag, target.nextSibling); }
      else if (style === "delete") { target.remove(); added = []; }
      else if (style === "none") added = [];
      else { var gone = target.childNodes; gone.forEach(function (c) { c.parentNode = null; }); target.childNodes = []; target.appendChild(frag); dirty(); }
      added.forEach(function (n) { if (n.nodeType === 1) { runInline(n); process(n); hxFire(n, "htmx:load", { elt: n }); } });
      return added;
    }
    function issue(el, how, url, opts) {
      var v = how ? [how, url] : verbOf(el); if (!v) return Promise.resolve();
      var cf = owner(el, "hx-confirm"); if (cf && !how && !G.confirm(ha(cf, "hx-confirm"))) return Promise.resolve();
      var verb = v[0], u = v[1] || (G.location.pathname + G.location.search);
      var target = opts && opts.target ? opts.target : targetOf(el), style = (opts && opts.swap ? String(opts.swap).trim().split(/\s+/)[0] : "") || swapOf(el);
      if (!hxFire(el, "htmx:beforeRequest", { elt: el, target: target })) return Promise.resolve();
      var p = opts && opts.values ? new URLSearchParams(opts.values) : params(el, verb);
      var init = { method: verb, headers: { "HX-Request": "true", "HX-Current-URL": G.location.href } };
      if (target && target.getAttribute && target.getAttribute("id")) init.headers["HX-Target"] = target.getAttribute("id");
      if (el.getAttribute && el.getAttribute("id")) init.headers["HX-Trigger"] = el.getAttribute("id");
      if (el.getAttribute && el.getAttribute("name")) init.headers["HX-Trigger-Name"] = el.getAttribute("name");
      var q = p.toString();
      if (verb === "GET" || verb === "DELETE") { if (q) u += (u.indexOf("?") < 0 ? "?" : "&") + q; } else init.body = new URLSearchParams(q);
      return fetchImpl(u, init).then(function (r) {
        return r.text().then(function (text) {
          var h = r.headers;
          hxFire(el, "htmx:afterRequest", { elt: el, target: target, successful: r.ok, xhr: { status: r.status, responseText: text } });
          var go = h.get("hx-redirect") || h.get("hx-location");
          if (go) { if (go[0] === "{") { try { go = JSON.parse(go).path; } catch (e) {} } out.nav = resolve(go); return; }
          if (h.get("hx-refresh") === "true") { out.nav = G.location.pathname + G.location.search; return; }
          var tr = h.get("hx-trigger");
          if (tr) { try { var tj = tr[0] === "{" ? JSON.parse(tr) : null; (tj ? Object.keys(tj) : tr.split(",")).forEach(function (n) { hxFire(doc.body || doc.documentElement, n.trim(), tj ? tj[n] : {}); }); } catch (e) { err("HX-Trigger", e); } }
          if (!r.ok) { hxFire(el, "htmx:responseError", { elt: el, xhr: { status: r.status, responseText: text } }); return; }
          if (r.status === 204) return;
          var rt = h.get("hx-retarget"); if (rt) target = doc.querySelector(rt) || target;
          var rs = h.get("hx-reswap"); if (rs) style = rs.split(/\s+/)[0];
          if (!hxFire(el, "htmx:beforeSwap", { elt: el, target: target, xhr: { status: r.status, responseText: text } })) return;
          swapInto(target, text, style, el);
          var at = target && target.isConnected ? target : (doc.body || el);
          hxFire(at, "htmx:afterSwap", { elt: el, target: target }); hxFire(at, "htmx:afterSettle", { elt: el, target: target });
        });
      }, function (e) { hxFire(el, "htmx:sendError", { elt: el, error: String(e) }); });
    }
    function msOf(s) { var m = /^(\d+(?:\.\d+)?)(ms|s)?$/.exec(String(s).trim()); return m ? parseFloat(m[1]) * (m[2] === "s" ? 1000 : 1) : 0; }
    function triggersOf(el) {
      var spec = ha(el, "hx-trigger");
      if (!spec) { var t = el.localName; spec = t === "form" ? "submit" : ((t === "input" || t === "select" || t === "textarea") ? "change" : "click"); }
      return spec.split(",").map(function (s) {
        s = s.trim(); var m = /^every\s+(\S+)/.exec(s); if (m) return { every: msOf(m[1]) || 1000 };
        var parts = s.split(/\s+/), t = { name: parts[0], delay: 0, changed: false, once: false, from: null, filter: null };
        var fm = /^([\w:.-]+)\[(.*)\]$/.exec(parts[0]); if (fm) { t.name = fm[1]; t.filter = fm[2]; }
        parts.slice(1).forEach(function (mod) {
          if (mod === "changed") t.changed = true; else if (mod === "once") t.once = true;
          else if (mod.indexOf("delay:") === 0) t.delay = msOf(mod.slice(6)); else if (mod.indexOf("throttle:") === 0) t.delay = msOf(mod.slice(9));
          else if (mod.indexOf("from:") === 0) t.from = mod.slice(5);
        });
        return t;
      });
    }
    function process(root) {
      if (!root || root.nodeType !== 1) return;
      [root].concat(qsa(root, "*", false)).forEach(function (el) {
        if (el._hx || !verbOf(el)) return; el._hx = true;
        triggersOf(el).forEach(function (t) {
          if (t.every) { var tid = setTimer(function () { if (!el.isConnected) { clearTimer(tid); return; } issue(el); }, t.every, true); return; }
          if (t.name === "load" || t.name === "revealed" || t.name === "intersect") { issue(el); return; }
          var src = t.from ? (t.from === "body" ? doc.body : (t.from === "document" ? doc : (t.from === "window" ? win : doc.querySelector(t.from)))) : el;
          if (!src) return;
          var last = el.value, pend = 0, fired = false;
          var handler = function (ev) {
            if (t.once && fired) return;
            if (t.filter) { try { if (!(new Function("event", "with (event) { return (" + t.filter + "); }"))(ev)) return; } catch (e) { return; } }
            if (t.changed) { if (el.value === last) return; last = el.value; }
            if (t.name === "submit" || (el.localName === "a" && t.name === "click")) ev.preventDefault();
            fired = true;
            if (t.delay) { if (pend) clearTimer(pend); pend = setTimer(function () { pend = 0; issue(el); }, t.delay, false); } else issue(el);
          };
          src.addEventListener(t.name, handler);
        });
      });
    }
    var H = {
      __h3: true, version: "1.9.12 (HOM3 engine subset)", config: { defaultSwapStyle: "innerHTML", historyEnabled: false, allowScriptTags: true },
      process: process,
      ajax: function (verb, url, spec) {
        var o = typeof spec === "string" || (spec && spec.nodeType) ? { target: spec } : (spec || {});
        var tg = typeof o.target === "string" ? doc.querySelector(o.target) : (o.target || doc.body);
        var src = o.source ? (typeof o.source === "string" ? doc.querySelector(o.source) : o.source) : tg;
        return issue(src || doc.body, String(verb).toUpperCase(), url, { target: tg, swap: o.swap, values: o.values });
      },
      trigger: function (el, name, detail) { el = typeof el === "string" ? doc.querySelector(el) : el; if (el) hxFire(el, name, detail); },
      on: function (a, b, c) { if (typeof a === "string") { doc.addEventListener(a, b); return b; } a.addEventListener(b, c); return c; },
      off: function (a, b, c) { if (typeof a === "string") doc.removeEventListener(a, b); else a.removeEventListener(b, c); },
      onLoad: function (f) { doc.addEventListener("htmx:load", function (e) { f(e.detail.elt); }); },
      find: function (a, b) { return b ? a.querySelector(b) : doc.querySelector(a); },
      findAll: function (a, b) { return b ? a.querySelectorAll(b) : doc.querySelectorAll(a); },
      closest: function (el, s) { return el.closest(s); }, remove: function (el) { el.remove(); },
      addClass: function (el, c) { el.classList.add(c); }, removeClass: function (el, c) { el.classList.remove(c); }, toggleClass: function (el, c) { el.classList.toggle(c); },
      values: function (el) { var o = {}; params(el, "POST")._p.forEach(function (x) { o[x[0]] = x[1]; }); return o; },
      swap: function (target, html, spec) { swapInto(typeof target === "string" ? doc.querySelector(target) : target, html, (spec && spec.swapStyle) || "innerHTML", null); },
      logAll: function () {}, logger: null, defineExtension: function () {}, removeExtension: function () {}
    };
    G.htmx = H;
    return H;
  }

  G.__h3_load = function (j) {
    var p = JSON.parse(j);
    vw = Math.round(+p.vw) || 615; vh = Math.round(+p.vh) || 985;
    install(p.url); clock = +p.now || 0; moTurn = 0; observers = []; moSaid = false; nextId = 1; byJid = {}; timers = []; pending = {}; isDirty = true; lastHtml = ""; lastFrames = "[]"; focused = null; gesture = false;
    store = {}; sess = {}; canvases = []; cvDirty = false; stateNo = 0; glLive = false;
    actxLive = {}; mediaLive = {}; mediaAll = {}; audioTimer = 0; audioTicks = 0; blobUrls = {}; soundSaid = {};
    [[p.store, store], [p.session, sess]].forEach(function (pr) {
      try { var sv = pr[0] ? JSON.parse(pr[0]) : null; if (sv && typeof sv === "object") Object.keys(sv).forEach(function (k) { pr[1][k] = String(sv[k]); }); } catch (e) {}
    });
    storeDirty = false; sessDirty = false;
    parseInto(String(p.html || ""), doc);
    if (/\s(data-)?hx-(get|post|put|patch|delete)\s*=/.test(String(p.html || ""))) installHtmx();
    runScripts(p.scripts || {});
    doc.readyState = "interactive"; doc.dispatchEvent(new Event("DOMContentLoaded", { bubbles: true }));
    doc.readyState = "complete"; G.dispatchEvent(new Event("load"));
    if (G.htmx && G.htmx.__h3) G.htmx.process(doc.body || doc.documentElement);
    try { mediaAtLoad(); } catch (e) { err("the page's audio elements", e); }
    return "ok";
  };
  // An event from the engine's game frame: where the canvas is on the screen ("resize": what
  // getBoundingClientRect answers), a touch on it (pointer, mouse and touch events, and a click
  // for a tap), a key pressed or let go (a keyboard or the frame's pad) for the page's listeners.
  // A key listener that could want the frame's pad (arrows, Space, Enter): any, unless its own
  // text shows that it looks at no key (it takes nothing: an "anything happened" listener) or
  // only at keys the pad does not have (every look at the key is a comparison with a name, none
  // of them the pad's: the app's own scripts listen for Escape on every page). The app's
  // overlay scripts are not the page's either.
  var PAD_NAMES = { ArrowUp: 1, ArrowDown: 1, ArrowLeft: 1, ArrowRight: 1, Up: 1, Down: 1, Left: 1, Right: 1, " ": 1, Space: 1, Spacebar: 1, Enter: 1, NumpadEnter: 1, "37": 1, "38": 1, "39": 1, "40": 1, "32": 1, "13": 1 };
  function padListener(l) {
    if (/\/static\/overlay\//.test(l.by || "")) return false;
    var f = l.fn, src;
    if (typeof f !== "function") return true;
    try { src = Function.prototype.toString.call(f); } catch (e) { return true; }
    if (src.indexOf("[native code]") >= 0) return true;
    if (f.length === 0 && !/\b(arguments|event)\b/.test(src)) return false;
    var re = /\.(?:key|code|keyCode|which)\b(?:\s*[!=]==?\s*(?:"([^"\\]*)"|'([^'\\]*)'|(\d+))(?![\w.]))?/g, m, uses = 0, named = 0, pad = false;
    while ((m = re.exec(src))) { uses++; var v = m[1] != null ? m[1] : m[2] != null ? m[2] : m[3]; if (v != null) { named++; if (PAD_NAMES[v]) pad = true; } }
    return !(uses > 0 && uses === named && !pad);
  }
  var GAME_KEYS = { up: ["ArrowUp", "ArrowUp", 38], down: ["ArrowDown", "ArrowDown", 40], left: ["ArrowLeft", "ArrowLeft", 37], right: ["ArrowRight", "ArrowRight", 39], " ": [" ", "Space", 32], space: [" ", "Space", 32], enter: ["Enter", "Enter", 13], esc: ["Escape", "Escape", 27], back: ["Backspace", "Backspace", 8], tab: ["Tab", "Tab", 9],
    ",": [",", "Comma", 188], ".": [".", "Period", 190], "/": ["/", "Slash", 191], "[": ["[", "BracketLeft", 219], "]": ["]", "BracketRight", 221], ";": [";", "Semicolon", 186], "'": ["'", "Quote", 222], "-": ["-", "Minus", 189], "=": ["=", "Equal", 187], shift: ["Shift", "ShiftLeft", 16] };
  G.__h3_game = function (arg) { moTurn = 0;
    var a = JSON.parse(arg), cv = byJid[a.id], ev = typeof a.ev === "string" ? JSON.parse(a.ev) : a.ev;
    if (!ev || !ev.type) return "";
    try {
      if (ev.type === "resize") {
        if (cv) { cv._live = true; cv._mute = false; }
        if (cv && ev.rect) cv._rect = { x: ev.rect.x, y: ev.rect.y, left: ev.rect.x, top: ev.rect.y, width: ev.rect.w, height: ev.rect.h, right: ev.rect.x + ev.rect.w, bottom: ev.rect.y + ev.rect.h };
        return "";
      }
      if (ev.type === "keydown" || ev.type === "keyup") {
        var kk = String(ev.key), k = GAME_KEYS[kk] || [kk, kk.length === 1 ? (/[0-9]/.test(kk) ? "Digit" + kk : "Key" + kk.toUpperCase()) : kk, kk.length === 1 ? kk.toUpperCase().charCodeAt(0) : 0];
        var e = new Event(ev.type, { bubbles: true, cancelable: true });
        e.key = k[0]; e.code = k[1]; e.keyCode = e.which = k[2]; e.repeat = false; e.altKey = e.ctrlKey = e.metaKey = e.shiftKey = false;
        (doc.activeElement && doc.activeElement.isConnected ? doc.activeElement : (doc.body || doc.documentElement)).dispatchEvent(e);
        return "";
      }
      if (!cv) return "";
      var names = ev.type === "start" ? ["pointerdown", "mousedown", "touchstart"] : ev.type === "move" ? ["pointermove", "mousemove", "touchmove"] : ev.type === "end" ? ["pointerup", "mouseup", "touchend"] : [];
      var mk = function (t) {
        var e = new Event(t, { bubbles: true, cancelable: true }), r = cv._rect || { left: 0, top: 0 };
        e.clientX = e.pageX = e.x = ev.x; e.clientY = e.pageY = e.y = ev.y; e.offsetX = ev.x - r.left; e.offsetY = ev.y - r.top;
        e.button = 0; e.buttons = (t === "pointerup" || t === "mouseup" || t === "touchend" || t === "click") ? 0 : 1;
        e.pointerId = 1; e.pointerType = "touch"; e.isPrimary = true;
        var tp = { identifier: 0, clientX: ev.x, clientY: ev.y, pageX: ev.x, pageY: ev.y, target: cv };
        e.touches = t === "touchend" ? [] : [tp]; e.targetTouches = e.touches; e.changedTouches = [tp];
        return e;
      };
      names.forEach(function (t) { cv.dispatchEvent(mk(t)); });
      if (ev.type === "end" && ev.tap) cv.dispatchEvent(mk("click"));
    } catch (e2) { err("a game event (" + ev.type + ")", e2); }
    return "";
  };
  G.__h3_state = function () { moTurn = 0; return state(); };
  G.__h3_answer = function (j) { moTurn = 0;
    JSON.parse(j).forEach(function (a) {
      var p = pending[a.id]; if (!p) return; delete pending[a.id];
      if (a.status === 0) p.no(new TypeError(a.body || "network error")); else p.ok(new Response(a.status, a.body || "", a.ctype || "", a.headers, a.bin, a.blen));
    });
    return "ok";
  };
  G.__h3_tick = function (ms) { moTurn = 0;
    clock = +ms || clock;
    for (var guard = 0; guard < 64; guard++) {
      var due = timers.filter(function (t) { return t.at <= clock; }).sort(function (a, b) { return a.at - b.at; })[0];
      if (!due) break;
      if (due.every) due.at = clock + due.every; else clearTimer(due.id);
      runAt = due.at;
      try { typeof due.fn === "function" ? due.fn.apply(G, due.args) : (0, eval)(String(due.fn)); } catch (e) { err("timer", e); }
      runAt = -1;
    }
    return "ok";
  };
  G.__h3_click = function (id) { moTurn = 0;
    var el = byJid[id]; if (!el || !el.isConnected) return "gone";
    gesture = true;
    // a tap elsewhere leaves the field that had the keyboard (it hears change and blur first,
    // as in a browser); a handler that focuses it again keeps the keyboard up
    if (focused && focused !== el && !el.contains(focused)) { setFocus(null); out.focus = ""; }
    var kind = el.localName === "input" ? (el.getAttribute("type") || "").toLowerCase() : "";
    if (kind === "checkbox") el.checked = !el.checked; else if (kind === "radio") el.checked = true;
    // a dropdown: a tap moves to its next choice (the engine's way with dropdowns), and the page hears of it
    var chose = false;
    if (el.localName === "select" && !el.disabled) { var ops = el.options; if (ops.length) { el.selectedIndex = (el.selectedIndex + 1) % ops.length; chose = true; } }
    var ev = new Event("click", { bubbles: true, cancelable: true });
    if (el.dispatchEvent(ev)) {
      // what the browser would then do: follow a link, submit a form
      var a = el.closest("a"), b = el.closest("button, input[type=submit]");
      var lab = /^(input|select|textarea|button)$/.test(el.localName) ? null : el.closest("label");
      if (a && a.getAttribute("href") && a.getAttribute("href")[0] !== "#" && !/^javascript:/i.test(a.getAttribute("href"))) out.nav = resolve(a.getAttribute("href"));
      else if (isFileInput(el)) askFile(el);
      else if (b && (b.getAttribute("type") || "submit").toLowerCase() === "submit" && b.form) submitForm(b.form);
      else if (el.closest("summary") && el.closest("summary").parentNode && el.closest("summary").parentNode.localName === "details") {
        var dt = el.closest("summary").parentNode; dt.toggleAttribute("open"); dt.dispatchEvent(new Event("toggle"));
      }
      else if (lab) {
        // a label works its control, as in a browser: a switch flips, its click and change run
        var ctl = labelControl(lab);
        if (ctl && ctl !== el && !ctl.disabled) {
          var k2 = ctl.localName === "input" ? (ctl.getAttribute("type") || "").toLowerCase() : "";
          if (k2 === "checkbox") ctl.checked = !ctl.checked; else if (k2 === "radio") ctl.checked = true;
          if (ctl.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })) && isFileInput(ctl)) askFile(ctl);
          if (k2 === "checkbox" || k2 === "radio") ctl.dispatchEvent(new Event("change", { bubbles: true }));
        }
      }
    }
    if (kind === "checkbox" || kind === "radio") el.dispatchEvent(new Event("change", { bubbles: true }));
    if (chose) { el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true })); }
    gesture = false;
    return "ok";
  };
  G.__h3_file = function (j) { moTurn = 0;
    var p = JSON.parse(j), el = byJid[p.id]; if (!el) return "gone";
    el._files = [new FileRef(p.name, p.size, p.path)];
    el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true }));
    return "ok";
  };
  // ---------------------------------------------------------------- the field with the keyboard
  // The engine tells the page which field has the keyboard (a tap on it, Tab, a tap away) and
  // sends each key; the page's scripts hear what a browser would tell them: focus and blur,
  // keydown, input, keyup, change when the field is left with new text.
  G.__h3_focus = function (j) { moTurn = 0; gesture = false;
    var p = JSON.parse(j), el = p.id ? byJid[p.id] : null;
    if (el && (!el.isConnected || el.disabled || !isTextField(el))) el = null;
    setFocus(el);
    if (el && p.tap) { gesture = true; try { el.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })); } finally { gesture = false; } }
    return p.id && !el ? "gone" : "ok";
  };
  G.__h3_key = function (j) { moTurn = 0;
    var p = JSON.parse(j), el = byJid[p.id]; if (!el || !el.isConnected || !isTextField(el)) return "gone";
    if (focused !== el) setFocus(el);
    var k = String(p.key), NAMED = { back: "Backspace", enter: "Enter", tab: "Tab", esc: "Escape", left: "ArrowLeft", right: "ArrowRight", up: "ArrowUp", down: "ArrowDown" };
    // a key the engine names is that key (never its name typed into the field); the rest is text
    var isText = !NAMED[k] && !/^[a-z]{2,}$/.test(k), name = NAMED[k] || k;
    var code = name === "Backspace" ? 8 : name === "Enter" ? 13 : (name.length === 1 ? name.toUpperCase().charCodeAt(0) : 0);
    function kev(type) { var e = new Event(type, { bubbles: true, cancelable: true }); e.key = name; e.code = name.length === 1 ? "" : name; e.keyCode = e.which = code; e.shiftKey = e.ctrlKey = e.altKey = e.metaKey = false; e.isComposing = false; e.repeat = false; return e; }
    function typed(kind, data) { var e = new Event("input", { bubbles: true }); e.inputType = kind; e.data = data; el.dispatchEvent(e); }
    gesture = true;
    try {
      var go = el.dispatchEvent(kev("keydown"));
      if (go && isText) go = el.dispatchEvent(kev("keypress"));
      if (go && !el.disabled && !el.readOnly && !el.hasAttribute("readonly")) {
        var v = String(el.value == null ? "" : el.value), max = parseInt(el.getAttribute("maxlength") || "", 10);
        if (name === "Backspace") { if (v.length) { var cut = Array.from(v); cut.pop(); el.value = cut.join(""); typed("deleteContentBackward", null); } }
        else if (name === "Enter") {
          if (el.localName === "textarea") { el.value = v + "\n"; typed("insertLineBreak", null); }
          else {
            // Enter in a one-line field: its form is sent (if it has one) and the keyboard given back
            if (el.value !== el._v0) { el._v0 = el.value; el.dispatchEvent(new Event("change", { bubbles: true })); }
            var form = el.form || el.closest("form");
            if (form) submitForm(form);
            setFocus(null); out.focus = "";
          }
        }
        else if (isText && (!(max >= 0) || Array.from(v).length < max)) { el.value = v + k; typed("insertText", k); }
      }
      el.dispatchEvent(kev("keyup"));
    } finally { gesture = false; }
    return "ok";
  };
  // A finger on a slider: its value set where the finger is ("start" as it comes down, "move",
  // "end" as it lifts); the page hears input as the value changes and change when the finger
  // lifts on another value than it found, as from a browser's slider
  var rangeFrom = {};
  G.__h3_range = function (j) { moTurn = 0;
    var p = JSON.parse(j), el = byJid[p.id]; if (!el || !el.isConnected || el.disabled || !isRange(el)) return "gone";
    gesture = true;
    try {
      if (p.phase === "start" || rangeFrom[p.id] === undefined) rangeFrom[p.id] = el.value;
      var before = el.value; el.value = p.value;
      if (el.value !== before) el.dispatchEvent(new Event("input", { bubbles: true }));
      if (p.phase === "end") {
        if (el.value !== rangeFrom[p.id]) el.dispatchEvent(new Event("change", { bubbles: true }));
        delete rangeFrom[p.id];
      }
    } finally { gesture = false; }
    return "ok";
  };
  G.__h3_input = function (j) { moTurn = 0;
    var p = JSON.parse(j), el = byJid[p.id]; if (!el) return "gone";
    el.value = p.value;
    el.dispatchEvent(new Event("input", { bubbles: true })); el.dispatchEvent(new Event("keyup", { bubbles: true })); el.dispatchEvent(new Event("change", { bubbles: true }));
    if (p.enter) el.dispatchEvent(new Event("keydown", { bubbles: true, cancelable: true }));
    return "ok";
  };
  // The engine's layout, after each one: {"sc": CSS px to panel px, "sy": the page's scroll,
  // "h": the page's height, "vw"/"vh": the view, "r": [id, x, y, w, h, pinned, ...] for every
  // element with a box, "s": [id, max x, max y, x, y, ...] for every box that scrolls inside
  // itself}, all in panel px. Scripts that watch sizes (ResizeObserver) and scrolling hear of it.
  G.__h3_geom = function (j) { moTurn = 0;
    var p = JSON.parse(j), sc = +p.sc || geo.sc || 1.3, r = {}, sm = {}, i, a = p.r || [], b = p.s || [], n = 0;
    for (i = 0; i + 5 < a.length; i += 6) { r[a[i]] = { x: a[i + 1] / sc, y: a[i + 2] / sc, w: a[i + 3] / sc, h: a[i + 4] / sc, f: a[i + 5] ? 1 : 0 }; n++; }
    var moved = [];
    for (i = 0; i + 4 < b.length; i += 5) {
      var q = { mx: b[i + 1] / sc, my: b[i + 2] / sc, x: Math.min(b[i + 3], b[i + 1]) / sc, y: Math.min(b[i + 4], b[i + 2]) / sc }, hw = heard[b[i]] || (heard[b[i]] = { x: 0, y: 0 });
      sm[b[i]] = q; if (Math.abs(hw.x - q.x) >= 0.5 || Math.abs(hw.y - q.y) >= 0.5) { hw.x = q.x; hw.y = q.y; moved.push(String(b[i])); }
    }
    var vw0 = vw, vh0 = vh, first = !geo.n, wasBlind = blind;
    geo = { sc: sc, r: r, s: sm, sy: (+p.sy || 0) / sc, h: (+p.h || 0) / sc, n: n };
    blind = false; shEl = swEl = null;
    if (p.vw && p.vh) { vw = Math.round(p.vw / sc); vh = Math.round(p.vh / sc); G.innerWidth = G.outerWidth = vw; G.innerHeight = G.outerHeight = vh; }
    // what waited for a layout: the element a script wanted in view before it had a place
    var pv = pendView; pendView = [];
    pv.forEach(function (q) { if (q[0].isConnected) { try { intoView(q[0], q[1], true); } catch (e) { err("scrollIntoView", e); } } });
    moved.forEach(function (id) { var el = byJid[id]; if (el && el.isConnected) fire(el, new Event("scroll")); });
    if (Math.abs(heardSy - geo.sy) >= 0.5 && win) { heardSy = geo.sy; var e1 = new Event("scroll"); e1.target = doc; fire(doc, e1); fire(win, e1); }
    // a new size of the view, or sizes a script asked for before any were known: "resize"
    if ((vw0 !== vw || vh0 !== vh || (first && wasBlind)) && win) { var e2 = new Event("resize"); e2.target = win; fire(win, e2); }
    roRun();
    return "ok";
  };
  // The page scrolled under the finger (no new layout): {"sy": panel px}.
  G.__h3_scroll = function (j) { moTurn = 0;
    var p = JSON.parse(j), y = (+p.sy || 0) / geo.sc;
    geo.sy = y;
    if (Math.abs(y - heardSy) < 0.5) return "ok";
    heardSy = y;
    if (win) { var e = new Event("scroll"); e.target = doc; fire(doc, e); fire(win, e); }
    return "ok";
  };
  // A finger (or the mouse) on the page: {"t": "down" | "move" | "up" | "cancel", "x", "y" (panel
  // px in the view), "id": the element the engine's own tap would reach, "m": 1 for a mouse}.
  // The page hears pointer and mouse events on the element under the finger; the answer is "1"
  // while the page has taken the gesture for itself (it prevented the default of a down or a
  // move, or captured the pointer): the engine then leaves its own scrolling alone.
  G.__h3_ptr = function (j) { moTurn = 0;
    var p = JSON.parse(j), x = (+p.x || 0) / geo.sc, y = (+p.y || 0) / geo.sc, t = p.t;
    if (t === "down") {
      var el = (p.id && byJid[p.id] && byJid[p.id].isConnected ? byJid[p.id] : null) || hitTest(x, y) || doc.body;
      ptr = { el: el, cap: null, taken: false, down: true };
    }
    var target = ptr.cap || ptr.el; if (!target) return "0";
    if (!target.isConnected) target = doc.body;
    function send(type, buttons) {
      var e = new UIEvent(type, { bubbles: true, cancelable: true }); e.clientX = x; e.clientY = y; e.pageX = x; e.pageY = y + geo.sy; e.screenX = x; e.screenY = y;
      var r = rectOf(target); e.offsetX = x - r.left; e.offsetY = y - r.top;
      e.pointerId = 1; e.pointerType = p.m ? "mouse" : "touch"; e.isPrimary = true; e.button = 0; e.buttons = buttons; e.pressure = buttons ? 0.5 : 0; e.width = e.height = 1;
      e.ctrlKey = e.shiftKey = e.altKey = e.metaKey = false; e.view = win; e.detail = 0;
      target.dispatchEvent(e); return e.defaultPrevented;
    }
    gesture = true;
    try {
      if (t === "down") { if (send("pointerdown", 1)) ptr.taken = true; if (send("mousedown", 1)) ptr.taken = true; }
      else if (t === "move") { if (!ptr.down) return "0"; if (send("pointermove", 1)) ptr.taken = true; if (send("mousemove", 1)) ptr.taken = true; }
      else if (t === "up") { if (!ptr.down) return "0"; send("pointerup", 0); send("mouseup", 0); var took = ptr.taken; ptr = { el: null, cap: null, taken: false, down: false }; return took ? "1" : "0"; }
      else if (t === "cancel") { if (!ptr.down) return "0"; send("pointercancel", 0); ptr = { el: null, cap: null, taken: false, down: false }; return "0"; }
    } finally { gesture = false; }
    return ptr.taken ? "1" : "0";
  };
  // Ctrl+C on a keyboard: the whole text of the field that has the keyboard (not a password's).
  G.__h3_copy = function () {
    var el = focused; if (!el || !isTextField(el) || (el.getAttribute("type") || "").toLowerCase() === "password") return "";
    clipText = String(el.value == null ? "" : el.value); return clipText;
  };
  // A promise was rejected and nobody listened (the engine's door tells after each turn): the
  // page hears "unhandledrejection"; unless it takes it, the log names it.
  G.__h3_unhandled = function (reason, promise) {
    var e = new Event("unhandledrejection", { cancelable: true }); e.reason = reason; e.promise = promise; e.target = win;
    try { if (win) fire(win, e); } catch (x) {}
    if (!e.defaultPrevented) err("a promise nobody caught", reason);
  };
  ["__h3_click", "__h3_key", "__h3_game", "__h3_focus", "__h3_file", "__h3_input", "__h3_ptr", "__h3_range"].forEach(function (n) {
    var f = G[n]; if (typeof f !== "function") return;
    G[n] = function (arg) { trusted = true; try { return f(arg); } finally { trusted = false; } };
  });
})(typeof globalThis !== "undefined" ? globalThis : this);
