//! TrueType parsing and glyph rasterizing for HOM3OS.
//! Line-for-line port of model/ttf_model.py. IEEE f64 with the same operation
//! order and only + - * / floor ceil sqrt abs, so the bytes match the model.
//! Every read is bounds-checked: a damaged font gives an error, never a crash.

pub const MAX_COMPOSITE_DEPTH: usize = 8;

#[derive(Debug, Clone)]
pub struct FontError(pub String);

fn err<T>(m: &str) -> Result<T, FontError> {
    Err(FontError(m.to_string()))
}

fn rnd(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

#[derive(Clone, Copy, Debug)]
pub struct Pt {
    pub x: f64,
    pub y: f64,
    pub on: bool,
}

pub struct Face {
    d: Vec<u8>,
    tables: Vec<([u8; 4], usize, usize)>,
    pub upem: u16,
    loca_long: bool,
    pub ascent: i16,
    pub descent: i16,
    pub line_gap: i16,
    /// OS/2's average character width, and the left and right of all the glyphs' bounds (head):
    /// what a browser sizes a text field by (font units)
    pub avg_w: i16,
    pub x_min: i16,
    pub x_max: i16,
    n_hmetrics: u16,
    pub n_glyphs: u16,
    cmap_off: usize,
    cmap_fmt: u16,
    /// kerning as HarfBuzz applies it by default: the pair-positioning subtables of GPOS's
    /// 'kern' feature, lookup by lookup (offsets into the file); without them, the old 'kern'
    /// table's horizontal format-0 subtables (offset of the pairs, count)
    kern_gpos: Vec<Vec<usize>>,
    kern_old: Vec<(usize, usize)>,
    /// the standard ligatures a browser makes by default ('liga', 'clig', 'rlig' in GSUB): each
    /// lookup's ligature-substitution subtables, in lookup order
    liga: Vec<Vec<usize>>,
}

impl Face {
    pub fn new(data: Vec<u8>) -> Result<Face, FontError> {
        if data.len() < 12 {
            return err("too short");
        }
        let tag = [data[0], data[1], data[2], data[3]];
        if tag != [0, 1, 0, 0] && &tag != b"true" {
            return err("not a TrueType outline font");
        }
        let mut f = Face {
            d: data,
            tables: Vec::new(),
            upem: 0,
            loca_long: false,
            ascent: 0,
            descent: 0,
            line_gap: 0,
            avg_w: 0,
            x_min: 0,
            x_max: 0,
            n_hmetrics: 0,
            n_glyphs: 0,
            cmap_off: 0,
            cmap_fmt: 0,
            kern_gpos: Vec::new(),
            kern_old: Vec::new(),
            liga: Vec::new(),
        };
        let n = f.u16(4)? as usize;
        for i in 0..n {
            let o = 12 + 16 * i;
            if o + 16 > f.d.len() {
                return err("table directory past the end");
            }
            let t = [f.d[o], f.d[o + 1], f.d[o + 2], f.d[o + 3]];
            let off = f.u32(o + 8)? as usize;
            let ln = f.u32(o + 12)? as usize;
            if off.checked_add(ln).map(|e| e > f.d.len()).unwrap_or(true) {
                return Err(FontError(format!("table {} past the end", String::from_utf8_lossy(&t))));
            }
            f.tables.push((t, off, ln));
        }
        // loca and glyf are optional: bitmap-only fonts (colour emoji) have no outlines
        for need in [b"head", b"hhea", b"maxp", b"cmap", b"hmtx"].iter() {
            if f.table(need).is_none() {
                return Err(FontError(format!("missing table {}", String::from_utf8_lossy(*need))));
            }
        }
        let head = f.table(b"head").map(|t| t.0).unwrap_or(0);
        f.upem = f.u16(head + 18)?;
        f.loca_long = f.i16(head + 50)? == 1;
        f.x_min = f.i16(head + 36)?;
        f.x_max = f.i16(head + 40)?;
        if let Some((os2, len)) = f.table(b"OS/2") {
            if len >= 4 {
                f.avg_w = f.i16(os2 + 2)?;
            }
        }
        let hhea = f.table(b"hhea").map(|t| t.0).unwrap_or(0);
        f.ascent = f.i16(hhea + 4)?;
        f.descent = f.i16(hhea + 6)?;
        f.line_gap = f.i16(hhea + 8)?;
        f.n_hmetrics = f.u16(hhea + 34)?;
        let maxp = f.table(b"maxp").map(|t| t.0).unwrap_or(0);
        f.n_glyphs = f.u16(maxp + 4)?;
        if f.upem == 0 || f.n_hmetrics == 0 {
            return err("bad head or hhea");
        }
        let (o, fmt) = f.pick_cmap()?;
        f.cmap_off = o;
        f.cmap_fmt = fmt;
        // a damaged kerning or ligature table only means no kerning, or no ligatures
        f.kern_gpos = f.lookups(b"GPOS", &[b"kern"], 2, 9).unwrap_or_default();
        if f.kern_gpos.is_empty() {
            f.kern_old = f.old_kern().unwrap_or_default();
        }
        f.liga = f.lookups(b"GSUB", &[b"liga", b"clig", b"rlig"], 4, 7).unwrap_or_default();
        Ok(f)
    }

    /// A layout table's lookups for some features (script latn, else DFLT; its default
    /// language): each lookup's subtables of one type (or that type inside an extension), in
    /// lookup order. GPOS 'kern' pair positioning (type 2, extension 9); GSUB ligatures (4, 7).
    fn lookups(&self, table: &[u8; 4], tags: &[&[u8; 4]], want: u16, ext: u16) -> Result<Vec<Vec<usize>>, FontError> {
        let mut out: Vec<Vec<usize>> = Vec::new();
        let Some((g, _)) = self.table(table) else { return Ok(out) };
        let sl = g + self.u16(g + 4)? as usize;
        let fl = g + self.u16(g + 6)? as usize;
        let ll = g + self.u16(g + 8)? as usize;
        let ns = self.u16(sl)? as usize;
        let mut script = None;
        for wanted in [b"latn", b"DFLT"] {
            for i in 0..ns {
                let r = sl + 2 + 6 * i;
                if self.slice(r, 4)? == wanted.as_slice() {
                    script = Some(sl + self.u16(r + 4)? as usize);
                    break;
                }
            }
            if script.is_some() {
                break;
            }
        }
        let Some(sc) = script else { return Ok(out) };
        let dl = self.u16(sc)? as usize;
        if dl == 0 {
            return Ok(out);
        }
        let ls = sc + dl;
        let nfeat = self.u16(fl)? as usize;
        let mut idx: Vec<usize> = Vec::new();
        for k in 0..self.u16(ls + 4)? as usize {
            let fi = self.u16(ls + 6 + 2 * k)? as usize;
            if fi >= nfeat {
                continue;
            }
            let fr = fl + 2 + 6 * fi;
            let tag = self.slice(fr, 4)?;
            if tags.iter().any(|t| t.as_slice() == tag) {
                let ft = fl + self.u16(fr + 4)? as usize;
                for j in 0..self.u16(ft + 2)? as usize {
                    idx.push(self.u16(ft + 4 + 2 * j)? as usize);
                }
            }
        }
        idx.sort_unstable();
        idx.dedup();
        let nl = self.u16(ll)? as usize;
        for li in idx {
            if li >= nl {
                continue;
            }
            let lo = ll + self.u16(ll + 2 + 2 * li)? as usize;
            let typ = self.u16(lo)?;
            let mut subs: Vec<usize> = Vec::new();
            for si in 0..self.u16(lo + 4)? as usize {
                let mut so = lo + self.u16(lo + 6 + 2 * si)? as usize;
                let mut t = typ;
                if t == ext {
                    t = self.u16(so + 2)?;
                    so += self.u32(so + 4)? as usize;
                }
                if t == want {
                    subs.push(so);
                }
            }
            if !subs.is_empty() {
                out.push(subs);
            }
        }
        Ok(out)
    }

    /// The old 'kern' table (version 0): its horizontal format-0 subtables that kern (not
    /// minimum values, not across the line): where their pairs start and how many.
    fn old_kern(&self) -> Result<Vec<(usize, usize)>, FontError> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        let Some((k, _)) = self.table(b"kern") else { return Ok(out) };
        if self.u16(k)? != 0 {
            return Ok(out);
        }
        let mut o = k + 4;
        for _ in 0..self.u16(k + 2)? as usize {
            let len = self.u16(o + 2)? as usize;
            let cov = self.u16(o + 4)?;
            if cov >> 8 == 0 && cov & 0x7 == 1 {
                out.push((o + 14, self.u16(o + 6)? as usize));
            }
            if len < 6 {
                break;
            }
            o += len;
        }
        Ok(out)
    }

    /// How many ligature lookups the face has.
    pub fn liga_lookups(&self) -> usize {
        self.liga.len()
    }

    /// The ligature lookup's ligature for the glyphs from gs[0] on, as a browser makes it: its
    /// glyph and how many of the glyphs it takes (the first ligature of the first subtable that
    /// has one), or None.
    pub fn ligature(&self, lookup: usize, gs: &[u32]) -> Option<(u32, usize)> {
        let subs = self.liga.get(lookup)?;
        for &so in subs.iter() {
            if let Ok(Some(v)) = self.lig_sub(so, gs) {
                return Some(v);
            }
        }
        None
    }

    fn lig_sub(&self, so: usize, gs: &[u32]) -> Result<Option<(u32, usize)>, FontError> {
        if gs.is_empty() || self.u16(so)? != 1 {
            return Ok(None);
        }
        let Some(ci) = self.coverage(so + self.u16(so + 2)? as usize, gs[0])? else { return Ok(None) };
        if ci >= self.u16(so + 4)? as usize {
            return Ok(None);
        }
        let set = so + self.u16(so + 6 + 2 * ci)? as usize;
        for k in 0..self.u16(set)? as usize {
            let lig = set + self.u16(set + 2 + 2 * k)? as usize;
            let n = self.u16(lig + 2)? as usize;
            if n == 0 || n > gs.len() {
                continue;
            }
            let mut ok = true;
            for j in 1..n {
                if self.u16(lig + 4 + 2 * (j - 1))? as u32 != gs[j] {
                    ok = false;
                    break;
                }
            }
            if ok {
                return Ok(Some((self.u16(lig)? as u32, n)));
            }
        }
        Ok(None)
    }

    /// The kerning between two glyphs in font units: each kerning lookup's first subtable that
    /// takes the pair, added up (0 for none, or a damaged table).
    pub fn kern(&self, g1: u32, g2: u32) -> i32 {
        self.kern_r(g1, g2).unwrap_or(0)
    }

    fn kern_r(&self, g1: u32, g2: u32) -> Result<i32, FontError> {
        let mut k = 0i32;
        for subs in self.kern_gpos.iter() {
            for &so in subs.iter() {
                if let Some(v) = self.pair_pos(so, g1, g2)? {
                    k += v;
                    break;
                }
            }
        }
        for &(o, n) in self.kern_old.iter() {
            let key = (g1 << 16) | (g2 & 0xFFFF);
            let (mut lo, mut hi) = (0usize, n);
            while lo < hi {
                let mid = (lo + hi) / 2;
                let p = o + 6 * mid;
                let kk = (self.u16(p)? as u32) << 16 | self.u16(p + 2)? as u32;
                if kk == key {
                    k += self.i16(p + 4)? as i32;
                    break;
                }
                if kk < key {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
        }
        Ok(k)
    }

    /// A pair-positioning subtable's adjustment of the first glyph's advance (and the second's)
    /// for this pair, or None when it does not take the pair.
    fn pair_pos(&self, so: usize, g1: u32, g2: u32) -> Result<Option<i32>, FontError> {
        let fmt = self.u16(so)?;
        let Some(ci) = self.coverage(so + self.u16(so + 2)? as usize, g1)? else { return Ok(None) };
        let (vf1, vf2) = (self.u16(so + 4)?, self.u16(so + 6)?);
        let (s1, s2) = (2 * vf1.count_ones() as usize, 2 * vf2.count_ones() as usize);
        match fmt {
            1 => {
                if ci >= self.u16(so + 8)? as usize {
                    return Ok(None);
                }
                let ps = so + self.u16(so + 10 + 2 * ci)? as usize;
                let rec = 2 + s1 + s2;
                let (mut lo, mut hi) = (0usize, self.u16(ps)? as usize);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = ps + 2 + rec * mid;
                    let g = self.u16(r)? as u32;
                    if g == g2 {
                        return Ok(Some(self.x_adv(r + 2, vf1)? + self.x_adv(r + 2 + s1, vf2)?));
                    }
                    if g < g2 {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                Ok(None)
            }
            2 => {
                let c1 = self.class_of(so + self.u16(so + 8)? as usize, g1)? as usize;
                let c2 = self.class_of(so + self.u16(so + 10)? as usize, g2)? as usize;
                let (n1, n2) = (self.u16(so + 12)? as usize, self.u16(so + 14)? as usize);
                if c1 >= n1 || c2 >= n2 {
                    return Ok(None);
                }
                let r = so + 16 + (c1 * n2 + c2) * (s1 + s2);
                Ok(Some(self.x_adv(r, vf1)? + self.x_adv(r + s1, vf2)?))
            }
            _ => Ok(None),
        }
    }

    /// A value record's x advance (0 when its format has none).
    fn x_adv(&self, r: usize, vf: u16) -> Result<i32, FontError> {
        if vf & 4 == 0 {
            return Ok(0);
        }
        Ok(self.i16(r + 2 * (vf & 3).count_ones() as usize)? as i32)
    }

    /// A glyph's place in a coverage table, or None.
    fn coverage(&self, o: usize, g: u32) -> Result<Option<usize>, FontError> {
        match self.u16(o)? {
            1 => {
                let (mut lo, mut hi) = (0usize, self.u16(o + 2)? as usize);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let v = self.u16(o + 4 + 2 * mid)? as u32;
                    if v == g {
                        return Ok(Some(mid));
                    }
                    if v < g {
                        lo = mid + 1;
                    } else {
                        hi = mid;
                    }
                }
                Ok(None)
            }
            2 => {
                let (mut lo, mut hi) = (0usize, self.u16(o + 2)? as usize);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = o + 4 + 6 * mid;
                    let (s, e) = (self.u16(r)? as u32, self.u16(r + 2)? as u32);
                    if g < s {
                        hi = mid;
                    } else if g > e {
                        lo = mid + 1;
                    } else {
                        return Ok(Some(self.u16(r + 4)? as usize + (g - s) as usize));
                    }
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    /// A glyph's class in a class definition table (0 when it is not listed).
    fn class_of(&self, o: usize, g: u32) -> Result<u16, FontError> {
        match self.u16(o)? {
            1 => {
                let (s, n) = (self.u16(o + 2)? as u32, self.u16(o + 4)? as u32);
                if g >= s && g < s + n {
                    self.u16(o + 6 + 2 * (g - s) as usize)
                } else {
                    Ok(0)
                }
            }
            2 => {
                let (mut lo, mut hi) = (0usize, self.u16(o + 2)? as usize);
                while lo < hi {
                    let mid = (lo + hi) / 2;
                    let r = o + 4 + 6 * mid;
                    let (s, e) = (self.u16(r)? as u32, self.u16(r + 2)? as u32);
                    if g < s {
                        hi = mid;
                    } else if g > e {
                        lo = mid + 1;
                    } else {
                        return self.u16(r + 4);
                    }
                }
                Ok(0)
            }
            _ => Ok(0),
        }
    }

    /// (offset, length) of a table.
    pub fn table(&self, tag: &[u8; 4]) -> Option<(usize, usize)> {
        self.tables.iter().find(|(t, _, _)| t == tag).map(|(_, o, l)| (*o, *l))
    }

    /// Bytes [o, o+len) of the font file.
    pub fn slice(&self, o: usize, len: usize) -> Result<&[u8], FontError> {
        match o.checked_add(len) {
            Some(end) if end <= self.d.len() => Ok(&self.d[o..end]),
            _ => err("read past the end"),
        }
    }

    pub fn u8(&self, o: usize) -> Result<u8, FontError> {
        match self.d.get(o) {
            Some(b) => Ok(*b),
            None => err("read past the end"),
        }
    }

    pub fn u16(&self, o: usize) -> Result<u16, FontError> {
        Ok(((self.u8(o)? as u16) << 8) | self.u8(o + 1)? as u16)
    }

    fn i16(&self, o: usize) -> Result<i16, FontError> {
        Ok(self.u16(o)? as i16)
    }

    pub fn u32(&self, o: usize) -> Result<u32, FontError> {
        Ok(((self.u16(o)? as u32) << 16) | self.u16(o + 2)? as u32)
    }

    fn pick_cmap(&self) -> Result<(usize, u16), FontError> {
        let base = self.table(b"cmap").map(|t| t.0).unwrap_or(0);
        let n = self.u16(base + 2)? as usize;
        let mut best: Option<(usize, u16)> = None;
        let mut best_rank = 99;
        for i in 0..n {
            let rec = base + 4 + 8 * i;
            let pid = self.u16(rec)?;
            let eid = self.u16(rec + 2)?;
            let off = self.u32(rec + 4)? as usize;
            let sub = base + off;
            let fmt = self.u16(sub)?;
            let mut rank = 99;
            if fmt == 12 && ((pid == 3 && eid == 10) || pid == 0) {
                rank = 0;
            } else if fmt == 4 && ((pid == 3 && eid == 1) || pid == 0) {
                rank = 1;
            }
            if rank < best_rank {
                best = Some((sub, fmt));
                best_rank = rank;
            }
        }
        match best {
            Some(b) => Ok(b),
            None => err("no Unicode cmap (format 4 or 12)"),
        }
    }

    /// Glyph id for a code point (0 = missing).
    pub fn glyph_index(&self, cp: u32) -> Result<u32, FontError> {
        let sub = self.cmap_off;
        if self.cmap_fmt == 4 {
            if cp > 0xFFFF {
                return Ok(0);
            }
            let segx2 = self.u16(sub + 6)? as usize;
            let nseg = segx2 / 2;
            let ends = sub + 14;
            let starts = sub + 16 + segx2;
            let deltas = starts + segx2;
            let ranges = starts + 2 * segx2;
            let (mut lo, mut hi) = (0usize, nseg);
            while lo < hi {
                let mid = (lo + hi) / 2;
                if (self.u16(ends + 2 * mid)? as u32) < cp {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo >= nseg {
                return Ok(0);
            }
            let start = self.u16(starts + 2 * lo)? as u32;
            if cp < start {
                return Ok(0);
            }
            let delta = self.u16(deltas + 2 * lo)? as u32;
            let ro = self.u16(ranges + 2 * lo)? as usize;
            if ro == 0 {
                return Ok((cp + delta) & 0xFFFF);
            }
            let g = self.u16(ranges + 2 * lo + ro + 2 * (cp - start) as usize)? as u32;
            return Ok(if g != 0 { (g + delta) & 0xFFFF } else { 0 });
        }
        let ngroups = self.u32(sub + 12)? as usize;
        let (mut lo, mut hi) = (0usize, ngroups);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let g = sub + 16 + 12 * mid;
            if self.u32(g + 4)? < cp {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo >= ngroups {
            return Ok(0);
        }
        let g = sub + 16 + 12 * lo;
        let start = self.u32(g)?;
        if cp < start {
            return Ok(0);
        }
        Ok(self.u32(g + 8)? + (cp - start))
    }

    pub fn advance(&self, gid: u32) -> Result<u16, FontError> {
        let hm = self.table(b"hmtx").map(|t| t.0).unwrap_or(0);
        let i = if gid < self.n_hmetrics as u32 { gid as usize } else { self.n_hmetrics as usize - 1 };
        self.u16(hm + 4 * i)
    }

    fn glyph_range(&self, gid: u32) -> Result<Option<(usize, usize)>, FontError> {
        if gid >= self.n_glyphs as u32 || self.table(b"loca").is_none() || self.table(b"glyf").is_none() {
            return Ok(None);
        }
        let loca = self.table(b"loca").map(|t| t.0).unwrap_or(0);
        let g = gid as usize;
        let (a, b) = if self.loca_long {
            (self.u32(loca + 4 * g)? as usize, self.u32(loca + 4 * g + 4)? as usize)
        } else {
            (2 * self.u16(loca + 2 * g)? as usize, 2 * self.u16(loca + 2 * g + 2)? as usize)
        };
        if b <= a {
            return Ok(None);
        }
        let (g0, glen) = self.table(b"glyf").unwrap_or((0, 0));
        if b > glen {
            return Err(FontError(format!("glyph {} past glyf", gid)));
        }
        Ok(Some((g0 + a, g0 + b)))
    }

    /// Contours in font units; composites resolved with their transforms.
    pub fn contours(&self, gid: u32, depth: usize) -> Result<Vec<Vec<Pt>>, FontError> {
        let (o, end) = match self.glyph_range(gid)? {
            Some(r) => r,
            None => return Ok(Vec::new()),
        };
        let nc = self.i16(o)?;
        if nc >= 0 {
            return self.simple(o, nc as usize, end);
        }
        if depth >= MAX_COMPOSITE_DEPTH {
            return err("composite glyphs nested too deep");
        }
        self.composite(o, end, depth)
    }

    fn simple(&self, o: usize, nc: usize, end: usize) -> Result<Vec<Vec<Pt>>, FontError> {
        let mut p = o + 10;
        let mut ends: Vec<usize> = Vec::with_capacity(nc);
        for i in 0..nc {
            ends.push(self.u16(p + 2 * i)? as usize);
        }
        p += 2 * nc;
        let npts = if nc > 0 { ends[nc - 1] + 1 } else { 0 };
        let ilen = self.u16(p)? as usize;
        p += 2 + ilen;
        let mut flags: Vec<u8> = Vec::with_capacity(npts);
        while flags.len() < npts {
            if p >= end {
                return err("flags past the glyph");
            }
            let f = self.u8(p)?;
            p += 1;
            flags.push(f);
            if f & 8 != 0 {
                let rep = self.u8(p)? as usize;
                p += 1;
                for _ in 0..rep {
                    flags.push(f);
                }
            }
        }
        flags.truncate(npts);
        let mut xs: Vec<i64> = Vec::with_capacity(npts);
        let mut x: i64 = 0;
        for &f in flags.iter() {
            if f & 2 != 0 {
                let dx = self.u8(p)? as i64;
                p += 1;
                x += if f & 16 != 0 { dx } else { -dx };
            } else if f & 16 == 0 {
                x += self.i16(p)? as i64;
                p += 2;
            }
            xs.push(x);
        }
        let mut ys: Vec<i64> = Vec::with_capacity(npts);
        let mut y: i64 = 0;
        for &f in flags.iter() {
            if f & 4 != 0 {
                let dy = self.u8(p)? as i64;
                p += 1;
                y += if f & 32 != 0 { dy } else { -dy };
            } else if f & 32 == 0 {
                y += self.i16(p)? as i64;
                p += 2;
            }
            ys.push(y);
        }
        if p > end {
            return err("coordinates past the glyph");
        }
        let mut out: Vec<Vec<Pt>> = Vec::with_capacity(nc);
        let mut s = 0usize;
        for &e in ends.iter() {
            if e >= npts || e + 1 < s {
                return err("bad contour end");
            }
            let mut c: Vec<Pt> = Vec::with_capacity(e + 1 - s);
            for i in s..e + 1 {
                c.push(Pt { x: xs[i] as f64, y: ys[i] as f64, on: flags[i] & 1 != 0 });
            }
            out.push(c);
            s = e + 1;
        }
        Ok(out)
    }

    fn composite(&self, o: usize, end: usize, depth: usize) -> Result<Vec<Vec<Pt>>, FontError> {
        let mut p = o + 10;
        let mut out: Vec<Vec<Pt>> = Vec::new();
        loop {
            let flags = self.u16(p)?;
            let gid = self.u16(p + 2)? as u32;
            p += 4;
            let a1: i64;
            let a2: i64;
            if flags & 1 != 0 {
                a1 = self.i16(p)? as i64;
                a2 = self.i16(p + 2)? as i64;
                p += 4;
            } else {
                a1 = self.u8(p)? as i8 as i64;
                a2 = self.u8(p + 1)? as i8 as i64;
                p += 2;
            }
            let (dx, dy) = if flags & 2 != 0 { (a1 as f64, a2 as f64) } else { (0.0, 0.0) };
            let (mut a, mut b, mut c, mut d) = (1.0f64, 0.0f64, 0.0f64, 1.0f64);
            if flags & 8 != 0 {
                a = self.i16(p)? as f64 / 16384.0;
                d = a;
                p += 2;
            } else if flags & 0x40 != 0 {
                a = self.i16(p)? as f64 / 16384.0;
                d = self.i16(p + 2)? as f64 / 16384.0;
                p += 4;
            } else if flags & 0x80 != 0 {
                a = self.i16(p)? as f64 / 16384.0;
                b = self.i16(p + 2)? as f64 / 16384.0;
                c = self.i16(p + 4)? as f64 / 16384.0;
                d = self.i16(p + 6)? as f64 / 16384.0;
                p += 8;
            }
            for cont in self.contours(gid, depth + 1)? {
                let t: Vec<Pt> = cont.iter().map(|q| Pt { x: q.x * a + q.y * c + dx, y: q.x * b + q.y * d + dy, on: q.on }).collect();
                out.push(t);
            }
            if flags & 0x20 == 0 {
                break;
            }
            if p > end {
                return err("composite past the glyph");
            }
        }
        Ok(out)
    }
}

pub enum Seg {
    L(f64, f64, f64, f64),
    Q(f64, f64, f64, f64, f64, f64),
}

/// A contour as line and quadratic pieces (implied on-curve midpoints included).
pub fn segments(cont: &[Pt]) -> Vec<Seg> {
    let n = cont.len();
    if n == 0 {
        return Vec::new();
    }
    let start = cont.iter().position(|p| p.on);
    let (first, seq): ((f64, f64), Vec<Pt>) = match start {
        None => {
            let p0 = cont[0];
            let p1 = cont[1 % n];
            let mut s: Vec<Pt> = cont[1..].to_vec();
            s.push(cont[0]);
            (((p0.x + p1.x) / 2.0, (p0.y + p1.y) / 2.0), s)
        }
        Some(i) => {
            let mut s: Vec<Pt> = cont[i + 1..].to_vec();
            s.extend_from_slice(&cont[..i]);
            ((cont[i].x, cont[i].y), s)
        }
    };
    let mut out: Vec<Seg> = Vec::new();
    let mut cur = first;
    let mut ctrl: Option<(f64, f64)> = None;
    let mut all = seq;
    all.push(Pt { x: first.0, y: first.1, on: true });
    for q in all.iter() {
        if q.on {
            match ctrl {
                None => out.push(Seg::L(cur.0, cur.1, q.x, q.y)),
                Some((cx, cy)) => {
                    out.push(Seg::Q(cur.0, cur.1, cx, cy, q.x, q.y));
                    ctrl = None;
                }
            }
            cur = (q.x, q.y);
        } else {
            if let Some((cx, cy)) = ctrl {
                let mid = ((cx + q.x) / 2.0, (cy + q.y) / 2.0);
                out.push(Seg::Q(cur.0, cur.1, cx, cy, mid.0, mid.1));
                cur = mid;
            }
            ctrl = Some((q.x, q.y));
        }
    }
    out
}

/// Exact-area coverage accumulation. `line` follows font-rs's Raster::draw_line (raster.rs,
/// Copyright 2015 Google Inc., Apache-2.0: THIRD_PARTY_NOTICES.md), changed here: f64 in a fixed
/// order of operations, points left of the image moved to its edge, every write checked.
pub struct Raster {
    w: usize,
    h: usize,
    a: Vec<f64>,
}

impl Raster {
    pub fn new(w: usize, h: usize) -> Raster {
        Raster { w, h, a: vec![0.0; w * h + 4] }
    }

    fn add(&mut self, i: i64, v: f64) {
        if i >= 0 && (i as usize) < self.a.len() {
            self.a[i as usize] += v;
        }
    }

    pub fn line(&mut self, p0x_in: f64, p0y: f64, p1x_in: f64, p1y: f64) {
        let mut p0x = p0x_in;
        let mut p1x = p1x_in;
        if p0x < 0.0 {
            p0x = 0.0;
        }
        if p1x < 0.0 {
            p1x = 0.0;
        }
        if p0y == p1y {
            return;
        }
        let (dr, x0p, y0p, x1p, y1p) = if p0y < p1y { (1.0, p0x, p0y, p1x, p1y) } else { (-1.0, p1x, p1y, p0x, p0y) };
        let dxdy = (x1p - x0p) / (y1p - y0p);
        let mut x = x0p;
        if y0p < 0.0 {
            x = x - y0p * dxdy;
        }
        let ystart: i64 = if y0p > 0.0 { y0p.floor() as i64 } else { 0 };
        let yend: i64 = (self.h as i64).min(y1p.ceil() as i64);
        let w = self.w as i64;
        let mut y = ystart;
        while y < yend {
            let ls = y * w;
            let dy = ((y + 1) as f64).min(y1p) - (y as f64).max(y0p);
            let xnext = x + dxdy * dy;
            let d = dy * dr;
            let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
            let xaf = xa.floor();
            let xai = xaf as i64;
            let xbc = xb.ceil();
            let xbi = xbc as i64;
            if xbi <= xai + 1 {
                let xmf = 0.5 * (x + xnext) - xaf;
                self.add(ls + xai, d - d * xmf);
                self.add(ls + xai + 1, d * xmf);
            } else {
                let s = 1.0 / (xb - xa);
                let x0f = xa - xaf;
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = xb - xbc + 1.0;
                let am = 0.5 * s * x1f * x1f;
                self.add(ls + xai, d * a0);
                if xbi == xai + 2 {
                    self.add(ls + xai + 1, d * (1.0 - a0 - am));
                } else {
                    let a1 = s * (1.5 - x0f);
                    self.add(ls + xai + 1, d * (a1 - a0));
                    let mut xi = xai + 2;
                    while xi < xbi - 1 {
                        self.add(ls + xi, d * s);
                        xi += 1;
                    }
                    let a2 = a1 + (xbi - xai - 3) as f64 * s;
                    self.add(ls + xbi - 1, d * (1.0 - a2 - am));
                }
                self.add(ls + xbi, d * am);
            }
            x = xnext;
            y += 1;
        }
    }

    pub fn quad(&mut self, p0x: f64, p0y: f64, p1x: f64, p1y: f64, p2x: f64, p2y: f64) {
        let ddx = p0x - 2.0 * p1x + p2x;
        let ddy = p0y - 2.0 * p1y + p2y;
        let dd = (ddx * ddx + ddy * ddy).sqrt();
        let mut n = 1 + (dd * 3.0).sqrt().floor() as i64;
        if n > 64 {
            n = 64;
        }
        let (mut px, mut py) = (p0x, p0y);
        for i in 1..n + 1 {
            let t = i as f64 / n as f64;
            let mt = 1.0 - t;
            let qx = mt * mt * p0x + 2.0 * mt * t * p1x + t * t * p2x;
            let qy = mt * mt * p0y + 2.0 * mt * t * p1y + t * t * p2y;
            self.line(px, py, qx, qy);
            px = qx;
            py = qy;
        }
    }

    pub fn coverage(&self) -> Vec<u8> {
        let mut out: Vec<u8> = vec![0; self.w * self.h];
        let mut acc = 0.0f64;
        for i in 0..self.w * self.h {
            acc += self.a[i];
            let mut v = acc.abs();
            if v > 1.0 {
                v = 1.0;
            }
            out[i] = (v * 255.0 + 0.5).floor() as u8;
        }
        out
    }
}

/// A glyph image: coverage rows, placed at (pen + left, baseline + top).
pub struct Bitmap {
    pub w: usize,
    pub h: usize,
    pub left: i64,
    pub top: i64,
    pub adv: i64,
    /// the advance in font units
    pub units: u16,
    pub cov: Vec<u8>,
}

pub fn glyph_bitmap(face: &Face, gid: u32, size: u32) -> Result<Bitmap, FontError> {
    glyph_bitmap_sk(face, gid, size as f64, 0.0, 0.0)
}

/// A glyph at a size in px (a fraction of one too), slanted by `skew` (x moves right by skew x
/// height above the baseline: a face's italic made from its upright, as a browser makes one
/// when the family has none, Skia's 1/4) and moved right by dx px (a quarter of a pixel at a
/// time: where between pixels a browser places it). The advance stays the upright's.
pub fn glyph_bitmap_sk(face: &Face, gid: u32, size: f64, skew: f64, dx: f64) -> Result<Bitmap, FontError> {
    let scale = size / face.upem as f64;
    let units = face.advance(gid)?;
    let adv = rnd(units as f64 * scale);
    let conts = face.contours(gid, 0)?;
    let empty = Bitmap { w: 0, h: 0, left: 0, top: 0, adv, units, cov: Vec::new() };
    // a point in font units to pixels (y down), moved and slanted
    let tf = |x: f64, y: f64| -> (f64, f64) {
        let px = if dx != 0.0 { x * scale + dx } else { x * scale };
        let py = -y * scale;
        if skew != 0.0 {
            (px - py * skew, py)
        } else {
            (px, py)
        }
    };
    let mut have = false;
    let (mut minx, mut maxx, mut miny, mut maxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for c in conts.iter() {
        for q in c.iter() {
            let (px, py) = tf(q.x, q.y);
            if !have {
                minx = px;
                maxx = px;
                miny = py;
                maxy = py;
                have = true;
            } else {
                minx = minx.min(px);
                maxx = maxx.max(px);
                miny = miny.min(py);
                maxy = maxy.max(py);
            }
        }
    }
    if !have {
        return Ok(empty);
    }
    let bx0 = minx.floor() as i64;
    let by0 = miny.floor() as i64;
    let bw = maxx.ceil() as i64 - bx0;
    let bh = maxy.ceil() as i64 - by0;
    if bw <= 0 || bh <= 0 || bw > 1024 || bh > 1024 {
        return Ok(empty);
    }
    let mut r = Raster::new(bw as usize + 2, bh as usize);
    let ox = bx0 as f64;
    let oy = by0 as f64;
    for c in conts.iter() {
        for s in segments(c) {
            match s {
                Seg::L(ax, ay, bx, by) => {
                    let (a0, a1) = tf(ax, ay);
                    let (b0, b1) = tf(bx, by);
                    r.line(a0 - ox, a1 - oy, b0 - ox, b1 - oy)
                }
                Seg::Q(ax, ay, cx, cy, bx, by) => {
                    let (a0, a1) = tf(ax, ay);
                    let (c0, c1) = tf(cx, cy);
                    let (b0, b1) = tf(bx, by);
                    r.quad(a0 - ox, a1 - oy, c0 - ox, c1 - oy, b0 - ox, b1 - oy)
                }
            }
        }
    }
    Ok(Bitmap { w: bw as usize + 2, h: bh as usize, left: bx0, top: by0, adv, units, cov: r.coverage() })
}

/// (ascent, descent, line height) in pixels, for a size in px (a fraction of one too).
pub fn line_metrics(face: &Face, size: f64) -> (i64, i64, i64) {
    let scale = size / face.upem as f64;
    let asc = rnd(face.ascent as f64 * scale);
    let desc = rnd(-(face.descent as f64) * scale);
    let gap = rnd(face.line_gap as f64 * scale);
    (asc, desc, asc + desc + gap)
}

/// A line of text on a gray canvas (the model's render_text): (w, h, pixels).
pub fn render_text(face: &Face, size: u32, text: &str, pad: i64) -> Result<(usize, usize, Vec<u8>), FontError> {
    let (asc, _desc, lh) = line_metrics(face, size as f64);
    let mut glyphs: Vec<(i64, Bitmap)> = Vec::new();
    let mut pen: i64 = 0;
    for ch in text.chars() {
        let gid = face.glyph_index(ch as u32)?;
        let g = glyph_bitmap(face, gid, size)?;
        let a = g.adv;
        glyphs.push((pen, g));
        pen += a;
    }
    let w = (pen + 2 * pad).max(0) as usize;
    let h = (lh + 2 * pad).max(0) as usize;
    let mut img: Vec<u8> = vec![0; w * h];
    for (px, g) in glyphs.iter() {
        for yy in 0..g.h {
            for xx in 0..g.w {
                let a = g.cov[yy * g.w + xx];
                if a == 0 {
                    continue;
                }
                let x = pad + px + g.left + xx as i64;
                let y = pad + asc + g.top + yy as i64;
                if x >= 0 && (x as usize) < w && y >= 0 && (y as usize) < h {
                    let i = y as usize * w + x as usize;
                    let v = img[i] as u32 + a as u32;
                    img[i] = if v > 255 { 255 } else { v as u8 };
                }
            }
        }
    }
    Ok((w, h, img))
}
