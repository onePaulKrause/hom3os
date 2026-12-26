//! ChaCha20 and Poly1305 as one AEAD (RFC 8439): the cipher the engine's TLS asks for first. Both
//! are additions, rotations and xors on words, so they take the same time whatever the key.
//! Poly1305's five 26-bit limbs are laid out as in Andrew Moon's poly1305-donna (public domain).

fn qr(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn le32(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

/// One 64-byte block of key stream.
pub fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut st = [0u32; 16];
    st[0] = 0x6170_7865;
    st[1] = 0x3320_646e;
    st[2] = 0x7962_2d32;
    st[3] = 0x6b20_6574;
    for i in 0..8 {
        st[4 + i] = le32(key, 4 * i);
    }
    st[12] = counter;
    for i in 0..3 {
        st[13 + i] = le32(nonce, 4 * i);
    }
    let mut w = st;
    for _ in 0..10 {
        qr(&mut w, 0, 4, 8, 12);
        qr(&mut w, 1, 5, 9, 13);
        qr(&mut w, 2, 6, 10, 14);
        qr(&mut w, 3, 7, 11, 15);
        qr(&mut w, 0, 5, 10, 15);
        qr(&mut w, 1, 6, 11, 12);
        qr(&mut w, 2, 7, 8, 13);
        qr(&mut w, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&w[i].wrapping_add(st[i]).to_le_bytes());
    }
    out
}

/// Xor the key stream, starting at block `counter`, into data.
pub fn xor_stream(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut ctr = counter;
    for chunk in data.chunks_mut(64) {
        let ks = block(key, ctr, nonce);
        for (d, k) in chunk.iter_mut().zip(ks.iter()) {
            *d ^= *k;
        }
        ctr = ctr.wrapping_add(1);
    }
}

/// Poly1305 over the message with a one-time key (26-bit limbs).
pub fn poly1305(key: &[u8; 32], msg: &[u8]) -> [u8; 16] {
    let r0 = le32(key, 0) & 0x3ff_ffff;
    let r1 = (le32(key, 3) >> 2) & 0x3ff_ff03;
    let r2 = (le32(key, 6) >> 4) & 0x3ff_c0ff;
    let r3 = (le32(key, 9) >> 6) & 0x3f0_3fff;
    let r4 = (le32(key, 12) >> 8) & 0x00f_ffff;
    let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
    let (mut h0, mut h1, mut h2, mut h3, mut h4) = (0u32, 0u32, 0u32, 0u32, 0u32);
    let m26 = 0x3ff_ffffu32;
    for chunk in msg.chunks(16) {
        let mut b = [0u8; 17];
        b[..chunk.len()].copy_from_slice(chunk);
        let hibit: u32 = if chunk.len() == 16 { 1 << 24 } else { 0 };
        if chunk.len() < 16 {
            b[chunk.len()] = 1;
        }
        h0 = h0.wrapping_add(le32(&b, 0) & m26);
        h1 = h1.wrapping_add((le32(&b, 3) >> 2) & m26);
        h2 = h2.wrapping_add((le32(&b, 6) >> 4) & m26);
        h3 = h3.wrapping_add((le32(&b, 9) >> 6) & m26);
        h4 = h4.wrapping_add((le32(&b, 12) >> 8) | hibit);
        let m = |a: u32, b: u32| a as u64 * b as u64;
        let d0 = m(h0, r0) + m(h1, s4) + m(h2, s3) + m(h3, s2) + m(h4, s1);
        let mut d1 = m(h0, r1) + m(h1, r0) + m(h2, s4) + m(h3, s3) + m(h4, s2);
        let mut d2 = m(h0, r2) + m(h1, r1) + m(h2, r0) + m(h3, s4) + m(h4, s3);
        let mut d3 = m(h0, r3) + m(h1, r2) + m(h2, r1) + m(h3, r0) + m(h4, s4);
        let mut d4 = m(h0, r4) + m(h1, r3) + m(h2, r2) + m(h3, r1) + m(h4, r0);
        d1 += d0 >> 26;
        h0 = (d0 as u32) & m26;
        d2 += d1 >> 26;
        h1 = (d1 as u32) & m26;
        d3 += d2 >> 26;
        h2 = (d2 as u32) & m26;
        d4 += d3 >> 26;
        h3 = (d3 as u32) & m26;
        let c = (d4 >> 26) as u32;
        h4 = (d4 as u32) & m26;
        h0 = h0.wrapping_add(c.wrapping_mul(5));
        h1 = h1.wrapping_add(h0 >> 26);
        h0 &= m26;
    }
    // full carry, then h - p where that is not negative
    let mut c = h1 >> 26;
    h1 &= m26;
    h2 = h2.wrapping_add(c);
    c = h2 >> 26;
    h2 &= m26;
    h3 = h3.wrapping_add(c);
    c = h3 >> 26;
    h3 &= m26;
    h4 = h4.wrapping_add(c);
    c = h4 >> 26;
    h4 &= m26;
    h0 = h0.wrapping_add(c.wrapping_mul(5));
    c = h0 >> 26;
    h0 &= m26;
    h1 = h1.wrapping_add(c);
    let mut g0 = h0.wrapping_add(5);
    c = g0 >> 26;
    g0 &= m26;
    let mut g1 = h1.wrapping_add(c);
    c = g1 >> 26;
    g1 &= m26;
    let mut g2 = h2.wrapping_add(c);
    c = g2 >> 26;
    g2 &= m26;
    let mut g3 = h3.wrapping_add(c);
    c = g3 >> 26;
    g3 &= m26;
    let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);
    // g4's top bit set: h < p, keep h
    let keep_g = (g4 >> 31).wrapping_sub(1);
    let keep_h = !keep_g;
    let h0 = (h0 & keep_h) | (g0 & keep_g);
    let h1 = (h1 & keep_h) | (g1 & keep_g);
    let h2 = (h2 & keep_h) | (g2 & keep_g);
    let h3 = (h3 & keep_h) | (g3 & keep_g);
    let h4 = (h4 & keep_h) | (g4 & keep_g);
    let w0 = h0 | (h1 << 26);
    let w1 = (h1 >> 6) | (h2 << 20);
    let w2 = (h2 >> 12) | (h3 << 14);
    let w3 = (h3 >> 18) | (h4 << 8);
    let f0 = w0 as u64 + le32(key, 16) as u64;
    let f1 = w1 as u64 + le32(key, 20) as u64 + (f0 >> 32);
    let f2 = w2 as u64 + le32(key, 24) as u64 + (f1 >> 32);
    let f3 = w3 as u64 + le32(key, 28) as u64 + (f2 >> 32);
    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&(f0 as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(f1 as u32).to_le_bytes());
    out[8..12].copy_from_slice(&(f2 as u32).to_le_bytes());
    out[12..16].copy_from_slice(&(f3 as u32).to_le_bytes());
    out
}

fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let ks = block(key, 0, nonce);
    let mut pk = [0u8; 32];
    pk.copy_from_slice(&ks[..32]);
    let mut mac = Vec::with_capacity(aad.len() + ct.len() + 48);
    mac.extend_from_slice(aad);
    while mac.len() % 16 != 0 {
        mac.push(0);
    }
    mac.extend_from_slice(ct);
    while mac.len() % 16 != 0 {
        mac.push(0);
    }
    mac.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    mac.extend_from_slice(&(ct.len() as u64).to_le_bytes());
    poly1305(&pk, &mac)
}

/// Encrypt in place and return the tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    xor_stream(key, 1, nonce, data);
    tag(key, nonce, aad, data)
}

/// Check the tag, then decrypt in place; false (and data untouched) if the tag is wrong.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], want: &[u8]) -> bool {
    let t = tag(key, nonce, aad, data);
    if !crate::sha2::ct_eq(&t, want) {
        return false;
    }
    xor_stream(key, 1, nonce, data);
    true
}
