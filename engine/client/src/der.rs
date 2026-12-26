//! DER (X.690) as certificates use it: one-byte tags, definite lengths up to four bytes. A reader
//! that never runs past its slice; anything malformed is None.

pub struct Der<'a> {
    d: &'a [u8],
    i: usize,
}

impl<'a> Der<'a> {
    pub fn new(d: &'a [u8]) -> Der<'a> {
        Der { d, i: 0 }
    }

    pub fn done(&self) -> bool {
        self.i >= self.d.len()
    }

    pub fn peek(&self) -> Option<u8> {
        self.d.get(self.i).copied()
    }

    /// The next element: (tag, content, the whole element).
    pub fn tlv(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let start = self.i;
        let tag = *self.d.get(self.i)?;
        if tag & 0x1f == 0x1f {
            return None;
        }
        let l0 = *self.d.get(self.i + 1)? as usize;
        let mut at = self.i + 2;
        let len = if l0 < 0x80 {
            l0
        } else {
            let n = l0 & 0x7f;
            if n == 0 || n > 4 {
                return None;
            }
            let mut v = 0usize;
            for _ in 0..n {
                v = (v << 8) | *self.d.get(at)? as usize;
                at += 1;
            }
            v
        };
        let end = at.checked_add(len)?;
        if end > self.d.len() {
            return None;
        }
        self.i = end;
        Some((tag, &self.d[at..end], &self.d[start..end]))
    }

    pub fn read(&mut self) -> Option<(u8, &'a [u8])> {
        self.tlv().map(|(t, b, _)| (t, b))
    }

    /// The next element, which must carry this tag.
    pub fn want(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.read()? {
            (t, b) if t == tag => Some(b),
            _ => None,
        }
    }

    /// An INTEGER's content bytes (two's complement; certificates' are positive).
    pub fn integer(&mut self) -> Option<&'a [u8]> {
        self.want(0x02)
    }

    /// Skip the next element when it carries this tag; its content if it did.
    pub fn optional(&mut self, tag: u8) -> Option<&'a [u8]> {
        if self.peek() == Some(tag) {
            self.want(tag)
        } else {
            None
        }
    }
}

/// A BIT STRING's bytes (no unused bits allowed, as in keys and signatures).
pub fn bits(b: &[u8]) -> Option<&[u8]> {
    if b.first() == Some(&0) {
        Some(&b[1..])
    } else {
        None
    }
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base64 (standard alphabet, padding optional, whitespace skipped).
pub fn base64(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut acc = 0u32;
    let mut n = 0;
    for c in s.bytes() {
        if c == b'=' {
            break;
        }
        if c.is_ascii_whitespace() {
            continue;
        }
        let v = B64.iter().position(|x| *x == c)? as u32;
        acc = (acc << 6) | v;
        n += 1;
        if n == 4 {
            out.push((acc >> 16) as u8);
            out.push((acc >> 8) as u8);
            out.push(acc as u8);
            acc = 0;
            n = 0;
        }
    }
    match n {
        0 => {}
        2 => out.push((acc >> 4) as u8),
        3 => {
            out.push((acc >> 10) as u8);
            out.push((acc >> 2) as u8);
        }
        _ => return None,
    }
    Some(out)
}

/// Every certificate in a PEM text.
pub fn pem_certs(text: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if l == "-----BEGIN CERTIFICATE-----" {
            cur = Some(String::new());
        } else if l == "-----END CERTIFICATE-----" {
            if let Some(b) = cur.take().and_then(|s| base64(&s)) {
                out.push(b);
            }
        } else if let Some(s) = cur.as_mut() {
            s.push_str(l);
        }
    }
    out
}
