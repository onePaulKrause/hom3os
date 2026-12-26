//! The page's HTML as a tree, built as the server module's _Tree builds it (the html.parser
//! rules the converter relies on): tag and attribute names lowercased, entities decoded, void
//! elements, p/li/option/tr/td/th/dt/dd closed by what follows, raw text inside script and
//! style, inline scripts collected. The first piece of the in-device browser; `hom3nfe
//! htmlcheck` compares its trees with the server module's over the same pages.

use crate::json::Value;

pub const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
/// How deep elements may nest. A deeper one is put beside the deepest instead of inside it, as
/// browsers do (Blink at 512): layout and styles walk the tree recursively, and a page nested
/// without end must not run the engine's stack out. Real pages stay far under it.
pub const MAX_DEPTH: usize = 256;
/// The most attributes one element keeps (real ones have a few dozen at most; each new one is
/// checked against those before it).
pub const MAX_ATTRS: usize = 256;
const VOID: &[&str] = &["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
const AUTO_CLOSE: &[(&str, &[&str])] = &[
    ("p", &["p", "div", "ul", "ol", "table", "form", "h1", "h2", "h3", "h4", "h5", "h6", "section"]),
    ("li", &["li"]),
    ("option", &["option"]),
    ("tr", &["tr", "tbody", "thead", "tfoot"]),
    ("td", &["td", "th", "tr", "tbody", "thead", "tfoot"]),
    ("th", &["td", "th", "tr", "tbody", "thead", "tfoot"]),
    ("tbody", &["tbody", "thead", "tfoot"]),
    ("thead", &["tbody", "thead", "tfoot"]),
    ("tfoot", &["tbody", "thead", "tfoot"]),
    ("dt", &["dt", "dd"]),
    ("dd", &["dt", "dd"]),
];
const ENTITIES: &[(&str, &str)] = &[
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", " "),
    ("copy", "©"),
    ("reg", "®"),
    ("trade", "™"),
    ("hellip", "…"),
    ("mdash", "—"),
    ("ndash", "–"),
    ("laquo", "«"),
    ("raquo", "»"),
    ("bull", "•"),
    ("middot", "·"),
    ("deg", "°"),
    ("times", "×"),
    ("divide", "÷"),
    ("rarr", "→"),
    ("larr", "←"),
    ("uarr", "↑"),
    ("darr", "↓"),
    ("harr", "↔"),
    ("euro", "€"),
    ("pound", "£"),
    ("yen", "¥"),
    ("cent", "¢"),
    ("sect", "§"),
    ("para", "¶"),
    ("frac12", "½"),
    ("frac14", "¼"),
    ("frac34", "¾"),
    ("plusmn", "±"),
    ("micro", "µ"),
    ("ouml", "ö"),
    ("auml", "ä"),
    ("uuml", "ü"),
    ("Ouml", "Ö"),
    ("Auml", "Ä"),
    ("Uuml", "Ü"),
    ("szlig", "ß"),
    ("eacute", "é"),
    ("egrave", "è"),
    ("ecirc", "ê"),
    ("agrave", "à"),
    ("aacute", "á"),
    ("ccedil", "ç"),
    ("ntilde", "ñ"),
    ("oacute", "ó"),
    ("ograve", "ò"),
    ("iacute", "í"),
    ("uacute", "ú"),
    ("ldquo", "“"),
    ("rdquo", "”"),
    ("lsquo", "‘"),
    ("rsquo", "’"),
    ("sbquo", "‚"),
    ("bdquo", "„"),
    ("dagger", "†"),
    ("Dagger", "‡"),
    ("permil", "‰"),
    ("lsaquo", "‹"),
    ("rsaquo", "›"),
    ("ensp", " "),
    ("emsp", " "),
    ("thinsp", " "),
    ("zwnj", "‌"),
    ("zwj", "‍"),
    ("shy", "­"),
    ("hearts", "♥"),
    ("spades", "♠"),
    ("clubs", "♣"),
    ("diams", "♦"),
    ("check", "✓"),
    ("cross", "✗"),
    ("star", "☆"),
    ("starf", "★"),
    ("infin", "∞"),
    ("ne", "≠"),
    ("le", "≤"),
    ("ge", "≥"),
    ("minus", "−"),
    ("lowast", "∗"),
    ("radic", "√"),
    ("sum", "∑"),
    ("prod", "∏"),
    ("alpha", "α"),
    ("beta", "β"),
    ("gamma", "γ"),
    ("delta", "δ"),
    ("pi", "π"),
    ("sigma", "σ"),
    ("omega", "ω"),
    ("Omega", "Ω"),
    ("Delta", "Δ"),
    ("Sigma", "Σ"),
    ("Pi", "Π"),
    ("mu", "μ"),
    ("lambda", "λ"),
    ("theta", "θ"),
    ("tau", "τ"),
    ("phi", "φ"),
    ("psi", "ψ"),
    ("chi", "χ"),
    ("epsilon", "ε"),
    ("eta", "η"),
    ("iota", "ι"),
    ("kappa", "κ"),
    ("nu", "ν"),
    ("omicron", "ο"),
    ("rho", "ρ"),
    ("upsilon", "υ"),
    ("xi", "ξ"),
    ("zeta", "ζ"),
    ("iexcl", "¡"),
    ("iquest", "¿"),
    ("ordf", "ª"),
    ("ordm", "º"),
    ("not", "¬"),
    ("macr", "¯"),
    ("acute", "´"),
    ("cedil", "¸"),
    ("sup1", "¹"),
    ("sup2", "²"),
    ("sup3", "³"),
    ("brvbar", "¦"),
    ("uml", "¨"),
    ("curren", "¤"),
    ("oslash", "ø"),
    ("Oslash", "Ø"),
    ("aring", "å"),
    ("Aring", "Å"),
    ("aelig", "æ"),
    ("AElig", "Æ"),
    ("eth", "ð"),
    ("ETH", "Ð"),
    ("thorn", "þ"),
    ("THORN", "Þ"),
    ("yacute", "ý"),
    ("Yacute", "Ý"),
    ("yuml", "ÿ"),
    ("Yuml", "Ÿ"),
    ("icirc", "î"),
    ("iuml", "ï"),
    ("igrave", "ì"),
    ("ocirc", "ô"),
    ("otilde", "õ"),
    ("ucirc", "û"),
    ("ugrave", "ù"),
    ("acirc", "â"),
    ("atilde", "ã"),
    ("Eacute", "É"),
    ("Egrave", "È"),
    ("Ecirc", "Ê"),
    ("Agrave", "À"),
    ("Aacute", "Á"),
    ("Acirc", "Â"),
    ("Atilde", "Ã"),
    ("Ccedil", "Ç"),
    ("Ntilde", "Ñ"),
    ("Oacute", "Ó"),
    ("Ograve", "Ò"),
    ("Ocirc", "Ô"),
    ("Otilde", "Õ"),
    ("Uacute", "Ú"),
    ("Ugrave", "Ù"),
    ("Ucirc", "Û"),
    ("Iacute", "Í"),
    ("Igrave", "Ì"),
    ("Icirc", "Î"),
    ("Iuml", "Ï"),
    ("oelig", "œ"),
    ("OElig", "Œ"),
    ("scaron", "š"),
    ("Scaron", "Š"),
    ("fnof", "ƒ"),
    ("circ", "ˆ"),
    ("tilde", "˜"),
    ("loz", "◊"),
    ("crarr", "↵"),
    ("forall", "∀"),
    ("part", "∂"),
    ("exist", "∃"),
    ("empty", "∅"),
    ("nabla", "∇"),
    ("isin", "∈"),
    ("notin", "∉"),
    ("ni", "∋"),
    ("and", "∧"),
    ("or", "∨"),
    ("cap", "∩"),
    ("cup", "∪"),
    ("int", "∫"),
    ("there4", "∴"),
    ("sim", "∼"),
    ("cong", "≅"),
    ("asymp", "≈"),
    ("equiv", "≡"),
    ("sub", "⊂"),
    ("sup", "⊃"),
    ("nsub", "⊄"),
    ("sube", "⊆"),
    ("supe", "⊇"),
    ("oplus", "⊕"),
    ("otimes", "⊗"),
    ("perp", "⊥"),
    ("sdot", "⋅"),
    ("lceil", "⌈"),
    ("rceil", "⌉"),
    ("lfloor", "⌊"),
    ("rfloor", "⌋"),
    ("lang", "⟨"),
    ("rang", "⟩"),
    ("prime", "′"),
    ("Prime", "″"),
    ("oline", "‾"),
    ("frasl", "⁄"),
    ("weierp", "℘"),
    ("image", "ℑ"),
    ("real", "ℜ"),
    ("alefsym", "ℵ"),
    ("hArr", "⇔"),
    ("lArr", "⇐"),
    ("rArr", "⇒"),
    ("uArr", "⇑"),
    ("dArr", "⇓"),
    ("QUOT", "\""),
    ("AMP", "&"),
    ("LT", "<"),
    ("GT", ">"),
];
pub const CP1252: &[(u32, u32)] = &[(128, 8364), (129, 129), (130, 8218), (131, 402), (132, 8222), (133, 8230), (134, 8224), (135, 8225), (136, 710), (137, 8240), (138, 352), (139, 8249), (140, 338), (141, 141), (142, 381), (143, 143), (144, 144), (145, 8216), (146, 8217), (147, 8220), (148, 8221), (149, 8226), (150, 8211), (151, 8212), (152, 732), (153, 8482), (154, 353), (155, 8250), (156, 339), (157, 157), (158, 382), (159, 376)];

#[derive(Clone)]
pub struct El {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<Node>,
}

#[derive(Clone)]
pub enum Node {
    El(El),
    Text(String),
}

pub struct Doc {
    pub root: El,
    pub scripts: Vec<String>,
}

impl El {
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn is_void(tag: &str) -> bool {
    VOID.contains(&tag)
}

fn auto_closes(open: &str, next: &str) -> bool {
    AUTO_CLOSE.iter().any(|(t, set)| *t == open && set.contains(&next))
}

/// &amp; &#65; &#x41; and the named entities a page uses, as html.unescape decodes them.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'&' {
            let ch = s[i..].chars().next().unwrap_or('&');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // numeric
        if i + 2 < b.len() && b[i + 1] == b'#' {
            let hex = b[i + 2] == b'x' || b[i + 2] == b'X';
            let start = if hex { i + 3 } else { i + 2 };
            let mut j = start;
            while j < b.len() && (if hex { b[j].is_ascii_hexdigit() } else { b[j].is_ascii_digit() }) {
                j += 1;
            }
            if j > start {
                let digits = &s[start..j];
                let code = if hex { u32::from_str_radix(digits, 16) } else { digits.parse::<u32>() };
                let end = if j < b.len() && b[j] == b';' { j + 1 } else { j };
                match code {
                    Ok(c) => {
                        let c = CP1252.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or(c);
                        match char::from_u32(c) {
                            Some(ch) if c != 0 && !(0xD800..=0xDFFF).contains(&c) => out.push(ch),
                            _ => out.push('\u{FFFD}'),
                        }
                    }
                    Err(_) => out.push('\u{FFFD}'),
                }
                i = end;
                continue;
            }
        }
        // named
        let mut j = i + 1;
        while j < b.len() && (b[j].is_ascii_alphanumeric()) && j - i <= 32 {
            j += 1;
        }
        if j > i + 1 && j < b.len() && b[j] == b';' {
            let name = &s[i + 1..j];
            if let Some((_, v)) = ENTITIES.iter().find(|(k, _)| *k == name) {
                out.push_str(v);
                i = j + 1;
                continue;
            }
        }
        out.push('&');
        i += 1;
    }
    out
}

struct Builder {
    stack: Vec<El>,
    scripts: Vec<String>,
}

impl Builder {
    fn top_tag(&self) -> String {
        self.stack.last().map(|e| e.tag.clone()).unwrap_or_default()
    }

    fn close_top(&mut self) {
        if self.stack.len() > 1 {
            if let Some(el) = self.stack.pop() {
                if let Some(p) = self.stack.last_mut() {
                    p.kids.push(Node::El(el));
                }
            }
        }
    }

    fn start(&mut self, tag: &str, attrs: Vec<(String, String)>, self_closing: bool) {
        let tag = tag.to_ascii_lowercase();
        // an element whose end tag may be left out ends where the next one starts, and so on up
        // (a row ends a cell and the row before it: <tr><td>a<tr><td>b)
        while self.stack.len() > 1 && auto_closes(&self.top_tag(), &tag) {
            self.close_top();
        }
        let el = El { tag: tag.clone(), attrs, kids: Vec::new() };
        if is_void(&tag) {
            if let Some(p) = self.stack.last_mut() {
                p.kids.push(Node::El(el));
            }
        } else {
            if self.stack.len() > MAX_DEPTH {
                // nested too deep: this one goes beside the deepest element, not inside it
                self.close_top();
            }
            self.stack.push(el);
            if self_closing {
                self.close_top();
            }
        }
    }

    fn end(&mut self, tag: &str) {
        let tag = tag.to_ascii_lowercase();
        if let Some(i) = self.stack.iter().rposition(|e| e.tag == tag) {
            if i == 0 {
                return;
            }
            while self.stack.len() > i {
                self.close_top();
            }
        }
    }

    fn data(&mut self, text: String) {
        if let Some(top) = self.stack.last_mut() {
            if top.tag == "script" && top.attr("src").is_none() {
                self.scripts.push(text.clone());
            }
            top.kids.push(Node::Text(text));
        }
    }
}

fn is_tag_start(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

/// The parsed page: a root element over everything, as the server module's _Tree.
pub fn parse(src: &str) -> Doc {
    let src = if src.len() > MAX_HTML_BYTES {
        let mut end = MAX_HTML_BYTES;
        while end > 0 && !src.is_char_boundary(end) {
            end -= 1;
        }
        &src[..end]
    } else {
        src
    };
    let b = src.as_bytes();
    let mut bl = Builder { stack: vec![El { tag: "root".to_string(), attrs: Vec::new(), kids: Vec::new() }], scripts: Vec::new() };
    let mut i = 0usize;
    let mut text = String::new();
    while i < b.len() {
        if b[i] != b'<' {
            let j = b[i..].iter().position(|c| *c == b'<').map(|p| i + p).unwrap_or(b.len());
            text.push_str(&src[i..j]);
            i = j;
            continue;
        }
        // '<' : comment, declaration, end tag, start tag, or just text
        if src[i..].starts_with("<!--") {
            flush(&mut bl, &mut text);
            i = match src[i + 4..].find("-->") {
                Some(p) => i + 4 + p + 3,
                None => b.len(),
            };
            continue;
        }
        if src[i..].starts_with("<!") || src[i..].starts_with("<?") {
            flush(&mut bl, &mut text);
            i = match src[i..].find('>') {
                Some(p) => i + p + 1,
                None => b.len(),
            };
            continue;
        }
        if src[i..].starts_with("</") {
            let mut j = i + 2;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                j += 1;
            }
            let name = src[i + 2..j].to_string();
            let close = match src[j..].find('>') {
                Some(p) => j + p + 1,
                None => b.len(),
            };
            if name.is_empty() || !is_tag_start(name.as_bytes()[0]) {
                text.push_str(&src[i..close]);
                i = close;
                continue;
            }
            flush(&mut bl, &mut text);
            bl.end(&name);
            i = close;
            continue;
        }
        if i + 1 < b.len() && is_tag_start(b[i + 1]) {
            let mut j = i + 1;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let name = src[i + 1..j].to_ascii_lowercase();
            let (attrs, end, self_closing) = parse_attrs(src, j);
            flush(&mut bl, &mut text);
            bl.start(&name, attrs, self_closing);
            i = end;
            if (name == "script" || name == "style") && !self_closing {
                // raw text up to the matching end tag
                let lower = src[i..].to_ascii_lowercase();
                let pat = format!("</{}", name);
                let p = lower.find(&pat).unwrap_or(lower.len());
                let raw = src[i..i + p].to_string();
                if !raw.is_empty() {
                    bl.data(raw);
                }
                i += p;
                if i < b.len() {
                    let close = match src[i..].find('>') {
                        Some(q) => i + q + 1,
                        None => b.len(),
                    };
                    bl.end(&name);
                    i = close;
                }
            }
            continue;
        }
        text.push('<');
        i += 1;
    }
    flush(&mut bl, &mut text);
    while bl.stack.len() > 1 {
        bl.close_top();
    }
    let root = match bl.stack.pop() {
        Some(r) => r,
        None => El { tag: "root".to_string(), attrs: Vec::new(), kids: Vec::new() },
    };
    Doc { root, scripts: bl.scripts }
}

fn flush(bl: &mut Builder, text: &mut String) {
    if !text.is_empty() {
        let t = std::mem::take(text);
        bl.data(unescape(&t));
    }
}

/// Attributes from position i (just after the tag name) to the closing '>': (attrs, index after '>', self-closing).
fn parse_attrs(src: &str, mut i: usize) -> (Vec<(String, String)>, usize, bool) {
    let b = src.as_bytes();
    let mut attrs: Vec<(String, String)> = Vec::new();
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= b.len() {
            return (attrs, i, false);
        }
        if b[i] == b'>' {
            return (attrs, i + 1, false);
        }
        if b[i] == b'/' {
            if i + 1 < b.len() && b[i + 1] == b'>' {
                return (attrs, i + 2, true);
            }
            i += 1;
            continue;
        }
        // name
        let ns = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'=' && !(b[i] == b'/' && i + 1 < b.len() && b[i + 1] == b'>') {
            i += 1;
        }
        let name = src[ns..i].to_ascii_lowercase();
        let mut value = String::new();
        let mut k = i;
        while k < b.len() && b[k].is_ascii_whitespace() {
            k += 1;
        }
        if k < b.len() && b[k] == b'=' {
            k += 1;
            while k < b.len() && b[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < b.len() && (b[k] == b'"' || b[k] == b'\'') {
                let q = b[k];
                let vs = k + 1;
                let ve = b[vs..].iter().position(|c| *c == q).map(|p| vs + p).unwrap_or(b.len());
                value = unescape(&src[vs..ve]);
                i = (ve + 1).min(b.len());
            } else {
                let vs = k;
                while k < b.len() && !b[k].is_ascii_whitespace() && b[k] != b'>' {
                    k += 1;
                }
                value = unescape(&src[vs..k]);
                i = k;
            }
        }
        if !name.is_empty() {
            if let Some(slot) = attrs.iter_mut().find(|(n, _)| *n == name) {
                slot.1 = value;
            } else if attrs.len() < MAX_ATTRS {
                attrs.push((name, value));
            }
        }
    }
}

/// {"t": tag, "a": {attrs}, "c": [kids]} with adjacent text joined, for the parity check.
pub fn dump(el: &El) -> Value {
    let mut kids: Vec<Value> = Vec::new();
    let mut text = String::new();
    for k in el.kids.iter() {
        match k {
            Node::Text(t) => text.push_str(t),
            Node::El(e) => {
                if !text.is_empty() {
                    kids.push(Value::Str(std::mem::take(&mut text)));
                }
                kids.push(dump(e));
            }
        }
    }
    if !text.is_empty() {
        kids.push(Value::Str(text));
    }
    let mut attrs: Vec<(String, Value)> = el.attrs.iter().map(|(k, v)| (k.clone(), Value::Str(v.clone()))).collect();
    attrs.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Obj(vec![
        ("t".to_string(), Value::Str(el.tag.clone())),
        ("a".to_string(), Value::Obj(attrs)),
        ("c".to_string(), Value::Arr(kids)),
    ])
}
