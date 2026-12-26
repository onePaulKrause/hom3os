//! `hom3nfe cryptocheck FIXTURES/web`: the web window's cryptography held to the standards'
//! own vectors (FIPS 180-4, RFC 4231, RFC 5869, RFC 7748, RFC 8439, FIPS 197, the GCM spec),
//! signatures and certificates made by openssl (tools/mkwebfixtures.sh), and the chain rules.

use crate::sha2::{self, hex, unhex, Alg};

struct T {
    n: usize,
    bad: Vec<String>,
}

impl T {
    fn ok(&mut self, cond: bool, what: &str) {
        self.n += 1;
        if !cond {
            self.bad.push(what.to_string());
        }
    }

    fn eq(&mut self, got: &[u8], want: &str, what: &str) {
        let w = unhex(want);
        self.n += 1;
        if got != w.as_slice() {
            self.bad.push(format!("{}: got {}", what, hex(got)));
        }
    }
}

fn arr32(h: &str) -> [u8; 32] {
    let v = unhex(h);
    let mut a = [0u8; 32];
    a.copy_from_slice(&v[..32]);
    a
}

fn arr12(h: &str) -> [u8; 12] {
    let v = unhex(h);
    let mut a = [0u8; 12];
    a.copy_from_slice(&v[..12]);
    a
}

fn hashes(t: &mut T) {
    t.eq(&sha2::hash(Alg::Sha256, b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855", "sha256 empty");
    t.eq(&sha2::hash(Alg::Sha256, b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", "sha256 abc");
    t.eq(
        &sha2::hash(Alg::Sha256, b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        "sha256 two blocks",
    );
    t.eq(&sha2::hash(Alg::Sha256, &vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0", "sha256 a million a");
    t.eq(
        &sha2::hash(Alg::Sha384, b"abc"),
        "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7",
        "sha384 abc",
    );
    t.eq(
        &sha2::hash(Alg::Sha512, b""),
        "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
        "sha512 empty",
    );
    t.eq(
        &sha2::hash(Alg::Sha512, b"abc"),
        "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
        "sha512 abc",
    );
    // the same message in pieces, split on and around block edges
    let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 + 3) as u8).collect();
    for alg in [Alg::Sha256, Alg::Sha384, Alg::Sha512] {
        let whole = sha2::hash(alg, &data);
        for cut in [1usize, 55, 56, 63, 64, 65, 111, 112, 127, 128, 129, 999] {
            let mut h = sha2::Hasher::new(alg);
            h.update(&data[..cut]);
            h.update(&data[cut..]);
            t.ok(h.digest() == whole, &format!("{:?} split at {}", alg, cut));
        }
    }
    t.eq(&sha2::hmac(Alg::Sha256, &[0x0b; 20], b"Hi There"), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7", "hmac-sha256 1");
    t.eq(&sha2::hmac(Alg::Sha256, b"Jefe", b"what do ya want for nothing?"), "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843", "hmac-sha256 2");
    t.eq(
        &sha2::hmac(Alg::Sha384, &[0x0b; 20], b"Hi There"),
        "afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59cfaea9ea9076ede7f4af152e8b2fa9cb6",
        "hmac-sha384 1",
    );
    t.eq(
        &sha2::hmac(Alg::Sha512, &[0x0b; 20], b"Hi There"),
        "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854",
        "hmac-sha512 1",
    );
    let prk = sha2::hkdf_extract(Alg::Sha256, &unhex("000102030405060708090a0b0c"), &[0x0b; 22]);
    t.eq(&prk, "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5", "hkdf prk");
    t.eq(
        &sha2::hkdf_expand(Alg::Sha256, &prk, &unhex("f0f1f2f3f4f5f6f7f8f9"), 42),
        "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
        "hkdf okm",
    );
}

fn x25519(t: &mut T) {
    let x = crate::x25519::x25519;
    t.eq(
        &x(&arr32("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"), &arr32("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c")),
        "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
        "x25519 1",
    );
    t.eq(
        &x(&arr32("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"), &arr32("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493")),
        "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957",
        "x25519 2",
    );
    let a = arr32("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let b = arr32("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let pa = crate::x25519::public_key(&a);
    let pb = crate::x25519::public_key(&b);
    t.eq(&pa, "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a", "x25519 alice public");
    t.eq(&pb, "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f", "x25519 bob public");
    t.eq(&x(&a, &pb), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742", "x25519 shared (alice)");
    t.eq(&x(&b, &pa), "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742", "x25519 shared (bob)");
}

fn chacha(t: &mut T) {
    let key = arr32("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
    t.eq(
        &crate::chacha::block(&key, 1, &arr12("000000090000004a00000000")),
        "10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4ed2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e",
        "chacha20 block",
    );
    t.eq(
        &crate::chacha::poly1305(&arr32("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b"), b"Cryptographic Forum Research Group"),
        "a8061dc1305136c6c22b8baf0c0127a9",
        "poly1305",
    );
    let k = arr32("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f");
    let n = arr12("070000004041424344454647");
    let aad = unhex("50515253c0c1c2c3c4c5c6c7");
    let pt = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.".to_vec();
    let mut ct = pt.clone();
    let tag = crate::chacha::seal(&k, &n, &aad, &mut ct);
    t.eq(&ct[..16], "d31a8d34648e60db7b86afbc53ef7ec2", "chacha20-poly1305 ciphertext");
    t.eq(&tag, "1ae10b594f09e26a7e902ecbd0600691", "chacha20-poly1305 tag");
    let mut back = ct.clone();
    t.ok(crate::chacha::open(&k, &n, &aad, &mut back, &tag) && back == pt, "chacha20-poly1305 opens");
    let mut bad = tag;
    bad[0] ^= 1;
    let mut back2 = ct.clone();
    t.ok(!crate::chacha::open(&k, &n, &aad, &mut back2, &bad) && back2 == ct, "chacha20-poly1305 refuses a wrong tag");
}

fn aes(t: &mut T) {
    let enc = |k: &str, p: &str| -> Vec<u8> {
        let a = match crate::aes::Aes::new(&unhex(k)) {
            Some(a) => a,
            None => return Vec::new(),
        };
        let mut b = [0u8; 16];
        b.copy_from_slice(&unhex(p));
        a.encrypt_block(&b).to_vec()
    };
    t.eq(&enc("000102030405060708090a0b0c0d0e0f", "00112233445566778899aabbccddeeff"), "69c4e0d86a7b0430d8cdb78070b4c55a", "aes-128");
    t.eq(&enc("2b7e151628aed2a6abf7158809cf4f3c", "3243f6a8885a308d313198a2e0370734"), "3925841d02dc09fbdc118597196a0b32", "aes-128 b");
    t.eq(
        &enc("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f", "00112233445566778899aabbccddeeff"),
        "8ea2b7ca516745bfeafc49904b496089",
        "aes-256",
    );
    let gcm = |k: &str, iv: &str, a: &str, p: &str| -> (Vec<u8>, Vec<u8>) {
        let g = match crate::aes::Gcm::new(&unhex(k)) {
            Some(g) => g,
            None => return (Vec::new(), Vec::new()),
        };
        let mut d = unhex(p);
        let tag = g.seal(&arr12(iv), &unhex(a), &mut d);
        (d, tag.to_vec())
    };
    let z16 = "00000000000000000000000000000000";
    let z12 = "000000000000000000000000";
    let (c, tg) = gcm(z16, z12, "", "");
    t.ok(c.is_empty(), "gcm 1 ciphertext");
    t.eq(&tg, "58e2fccefa7e3061367f1d57a4e7455a", "gcm 1 tag");
    let (c, tg) = gcm(z16, z12, "", z16);
    t.eq(&c, "0388dace60b6a392f328c2b971b2fe78", "gcm 2 ciphertext");
    t.eq(&tg, "ab6e47d42cec13bdf53a67b21257bddf", "gcm 2 tag");
    let k3 = "feffe9928665731c6d6a8f9467308308";
    let iv3 = "cafebabefacedbaddecaf888";
    let p3 = "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255";
    let (c, tg) = gcm(k3, iv3, "", p3);
    t.eq(&c, "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f5985", "gcm 3 ciphertext");
    t.eq(&tg, "4d5c2af327cd64a62cf35abd2ba6fab4", "gcm 3 tag");
    let (c, tg) = gcm(k3, iv3, "feedfacedeadbeeffeedfacedeadbeefabaddad2", &p3[..120]);
    t.eq(&c, "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091", "gcm 4 ciphertext");
    t.eq(&tg, "5bc94fbc3221a5db94fae95ae7121a47", "gcm 4 tag");
    let z32 = "0000000000000000000000000000000000000000000000000000000000000000";
    let (_, tg) = gcm(z32, z12, "", "");
    t.eq(&tg, "530f8afbc74536b9a963b4f1c4cb738b", "gcm 13 tag (aes-256)");
    let (c, tg) = gcm(z32, z12, "", z16);
    t.eq(&c, "cea7403d4d606b6e074ec5d3baf39d18", "gcm 14 ciphertext (aes-256)");
    t.eq(&tg, "d0d1c8a799996bf0265b98b5d48ab919", "gcm 14 tag (aes-256)");
    if let Some(g) = crate::aes::Gcm::new(&unhex(k3)) {
        let plain: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        let mut d = plain.clone();
        let tag = g.seal(&arr12(iv3), b"aad", &mut d);
        let mut back = d.clone();
        t.ok(g.open(&arr12(iv3), b"aad", &mut back, &tag) && back == plain, "gcm opens 300 bytes");
        let mut back2 = d.clone();
        t.ok(!g.open(&arr12(iv3), b"aaD", &mut back2, &tag), "gcm refuses changed additional data");
    }
}

fn read(dir: &str, f: &str) -> Vec<u8> {
    std::fs::read(format!("{}/{}", dir, f)).unwrap_or_default()
}

fn signatures(t: &mut T, dir: &str) {
    let msg = read(dir, "msg.bin");
    t.ok(msg == b"hom3 web window", "signature fixtures found");
    let rsa = crate::cert::spki_key(&read(dir, "rsa.spki"));
    let p256 = crate::cert::spki_key(&read(dir, "p256.spki"));
    let p384 = crate::cert::spki_key(&read(dir, "p384.spki"));
    let mut other = msg.clone();
    other.push(b'!');
    if let crate::cert::Key::Rsa { n, e } = &rsa {
        let s1 = read(dir, "rsa_pkcs1_sha256.sig");
        t.ok(crate::rsa::verify_pkcs1(n, e, Alg::Sha256, &msg, &s1), "rsa pkcs1 sha256");
        t.ok(!crate::rsa::verify_pkcs1(n, e, Alg::Sha256, &other, &s1), "rsa pkcs1 refuses another message");
        t.ok(!crate::rsa::verify_pkcs1(n, e, Alg::Sha384, &msg, &s1), "rsa pkcs1 refuses another hash");
        let s2 = read(dir, "rsa_pss_sha256.sig");
        t.ok(crate::rsa::verify_pss(n, e, Alg::Sha256, &msg, &s2), "rsa pss sha256");
        t.ok(!crate::rsa::verify_pss(n, e, Alg::Sha256, &other, &s2), "rsa pss refuses another message");
        let s3 = read(dir, "rsa_pss_sha384.sig");
        t.ok(crate::rsa::verify_pss(n, e, Alg::Sha384, &msg, &s3), "rsa pss sha384");
        let mut bad = s2.clone();
        if let Some(b) = bad.last_mut() {
            *b ^= 1;
        }
        t.ok(!crate::rsa::verify_pss(n, e, Alg::Sha256, &msg, &bad), "rsa pss refuses a changed signature");
    } else {
        t.ok(false, "rsa key read");
    }
    if let crate::cert::Key::Ec { curve, point } = &p256 {
        let s = read(dir, "p256_sha256.sig");
        t.ok(crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha256, &msg), &s), "ecdsa p-256");
        t.ok(!crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha256, &other), &s), "ecdsa p-256 refuses another message");
    } else {
        t.ok(false, "p-256 key read");
    }
    if let crate::cert::Key::Ec { curve, point } = &p384 {
        let s = read(dir, "p384_sha384.sig");
        t.ok(crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha384, &msg), &s), "ecdsa p-384");
        t.ok(!crate::ecc::verify(*curve, point, &sha2::hash(Alg::Sha384, &other), &s), "ecdsa p-384 refuses another message");
    } else {
        t.ok(false, "p-384 key read");
    }
}

fn ecdh(t: &mut T) {
    use crate::ecc::{keypair, ladder_agrees, shared, Curve};
    // RFC 5903 8.1 (P-256)
    let i = unhex("c88f01f510d9ac3f70a292daa2316de544e9aab8afe84049c62a9c57862d1433");
    let r = unhex("c6ef9c5d78ae012a011164acb397ce2088685d8f06bf9be0b283ab46476bee53");
    match (keypair(Curve::P256, &i), keypair(Curve::P256, &r)) {
        (Some((si, pi)), Some((sr, pr))) => {
            t.eq(&pi[1..33], "dad0b65394221cf9b051e1feca5787d098dfe637fc90b9ef945d0c3772581180", "p-256 public x (rfc 5903)");
            t.eq(&pi[33..], "5271a0461cdb8252d61f1c456fa3e59ab1f45b33accf5f58389e0577b8990bb3", "p-256 public y (rfc 5903)");
            t.eq(&pr[1..33], "d12dfb5289c8d4f81208b70270398c342296970a0bccb74c736fc7554494bf63", "p-256 peer x (rfc 5903)");
            t.eq(&shared(Curve::P256, &si, &pr).unwrap_or_default(), "d6840f6b42f6edafd13116e0e12565202fef8e9ece7dce03812464d04b9442de", "p-256 shared (rfc 5903)");
            t.ok(shared(Curve::P256, &sr, &pi) == shared(Curve::P256, &si, &pr), "p-256 shared both ways");
            let mut off = pr.clone();
            off[40] ^= 1;
            t.ok(shared(Curve::P256, &si, &off).is_none(), "p-256 refuses a point off the curve");
        }
        _ => t.ok(false, "p-256 key pairs"),
    }
    let a = unhex("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
    let b = unhex("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210");
    match (keypair(Curve::P384, &a), keypair(Curve::P384, &b)) {
        (Some((sa, pa)), Some((sb, pb))) => t.ok(shared(Curve::P384, &sa, &pb) == shared(Curve::P384, &sb, &pa) && shared(Curve::P384, &sa, &pb).is_some(), "p-384 shared both ways"),
        _ => t.ok(false, "p-384 key pairs"),
    }
    t.ok(ladder_agrees(Curve::P256, &i) && ladder_agrees(Curve::P256, &[0xffu8; 32][..]) , "p-256 ladder agrees with double-and-add");
    t.ok(ladder_agrees(Curve::P384, &a), "p-384 ladder agrees with double-and-add");
    let mut n = unhex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    t.ok(keypair(Curve::P256, &n).is_none(), "a scalar of n is refused");
    n[31] = 0x50;
    t.ok(keypair(Curve::P256, &n).is_some(), "n - 1 is a key");
}

fn certs(t: &mut T, dir: &str) {
    let roots = crate::cert::Roots::from_pem(&String::from_utf8_lossy(&read(dir, "roots.pem")));
    t.ok(roots.certs.len() == 2, "the two test roots read");
    let chain = |f: &str| -> Vec<Vec<u8>> { crate::der::pem_certs(&String::from_utf8_lossy(&read(dir, f))) };
    let now = crate::cert::days_from_civil(2027, 6, 1) * 86400;
    let mut check = |f: &str, host: &str, at: i64, want_ok: bool, want_err: &str| {
        let r = crate::cert::verify_server(&chain(f), host, at, &roots);
        let good = match &r {
            Ok(_) => want_ok,
            Err(e) => !want_ok && e.contains(want_err),
        };
        let what = match &r {
            Ok(c) => format!("{} for {}: accepted ({})", f, host, c.who()),
            Err(e) => format!("{} for {}: {}", f, host, e),
        };
        t.ok(good, &what);
    };
    check("leafR.pem", "site.test", now, true, "");
    check("leafR.pem", "www.site.test", now, true, "");
    check("leafR.pem", "a.b.site.test", now, false, "is for");
    check("leafR.pem", "other.test", now, false, "is for");
    check("leafP.pem", "pss.site.test", now, true, "");
    check("chainE.pem", "ec.site.test", now, true, "");
    check("leafE.pem", "ec.site.test", now, false, "does not trust");
    check("chainM.pem", "mixed.site.test", now, true, "");
    check("leafX.pem", "rogue.site.test", now, false, "does not trust");
    check("chainNok.pem", "ok.allowed.test", now, true, "");
    check("chainNbad.pem", "evil.test", now, false, "outside the names");
    check("leafR.pem", "site.test", crate::cert::days_from_civil(2050, 1, 1) * 86400, false, "expired");
    check("leafR.pem", "site.test", crate::cert::days_from_civil(2020, 1, 1) * 86400, false, "not valid until");
    let m = crate::cert::dns_match;
    t.ok(!m("*.example.com", "example.com"), "a wildcard needs a label");
    t.ok(!m("f*.example.com", "foo.example.com"), "no partial wildcards");
    t.ok(!m("*.com", "example.com"), "no wildcard for a whole top-level domain");
    t.ok(!m("*.co.uk", "example.co.uk"), "no wildcard for a registry's suffix");
    t.ok(m("*.github.io", "someone.github.io"), "a hosting company's own wildcard still matches");
    let named = crate::url::Url::parse("https://site.test/x").map(|u| crate::browse::file_name("attachment; filename=\"photo\u{202e}gpj.exe\"", &u));
    t.ok(named.as_deref() == Ok("photogpj.exe"), "a download's name loses its direction controls");
    t.ok(m("WWW.Example.COM", "www.example.com."), "names compare without case or the final dot");
    t.ok(crate::cert::date(0) == "1970-01-01" && crate::cert::days_from_civil(2000, 3, 1) == 11017, "dates");
    t.ok(crate::cert::date(crate::cert::days_from_civil(2026, 11, 19) * 86400 + 3600) == "2026-11-19", "dates both ways");
    // a device whose clock is behind: the check never goes earlier than the engine's build
    // day, and the page says that day was used
    let built = crate::web::BUILT;
    let late = "Certificate problem: the certificate expired on 2026-11-01 (this device's clock says 2026-11-20)";
    let said = crate::web::Web::behind_note(late, built - 21 * 86400);
    t.ok(
        said == format!("Certificate problem: the certificate expired on 2026-11-01. This device's clock is behind (it says {}), so the certificate was checked against {}, the day this engine was built.", crate::cert::date(built - 21 * 86400), crate::cert::date(built)),
        &format!("a clock behind the build day: the page says the build day was used ({})", said),
    );
    t.ok(crate::web::Web::behind_note(late, built + 86400) == late, "a clock at or past the build day: the message as it was");
    t.ok(crate::web::Web::behind_note("Certificate problem: the certificate is for a.test, not b.test", built - 86400) == "Certificate problem: the certificate is for a.test, not b.test", "a problem that is not about dates: as it was");
    t.ok(crate::web::Web::now() >= built, "the time certificates are checked against is never before the build day");
    let built = crate::cert::Roots::from_pem(crate::cert::BUILTIN);
    t.ok(built.certs.len() >= 100, &format!("the built-in roots read ({} of them)", built.certs.len()));
    // cookie name prefixes keep their promises
    if let Ok(u) = crate::url::Url::parse("https://shop.example.com/cart/view") {
        let kept = |h: &str| {
            let mut c = crate::web::Cookies::default();
            c.take(&u, h, 1_000);
            c.count() == 1
        };
        t.ok(kept("__Host-sid=1; Secure; Path=/"), "a __Host- cookie with Secure and Path=/ and no Domain is kept");
        t.ok(!kept("__Host-sid=1; Secure; Path=/; Domain=example.com"), "a __Host- cookie that names a Domain is refused");
        t.ok(!kept("__Host-sid=1; Secure") && !kept("__Host-sid=1; Secure; Path=/cart"), "a __Host- cookie without Path=/ is refused");
        t.ok(!kept("__host-sid=1; Path=/") && !kept("__SECURE-sid=1"), "the prefixes count in any case: without Secure they are refused");
        t.ok(!kept("sid=a\u{1}b; Secure") && kept("sid=ab; Secure"), "a cookie whose value carries a control character is refused");
    } else {
        t.ok(false, "the cookie checks' address parses");
    }
}

/// Bulk speed of the two ciphers here, in MB/s (for the log, not a check).
pub fn speeds() -> (u64, u64) {
    let mut data = vec![0x5au8; 2 * 1024 * 1024];
    let n = [7u8; 12];
    let t0 = std::time::Instant::now();
    let _ = crate::chacha::seal(&[9u8; 32], &n, b"", &mut data);
    let c = t0.elapsed().as_micros().max(1) as u64;
    let t1 = std::time::Instant::now();
    if let Some(g) = crate::aes::Gcm::new(&[3u8; 16]) {
        let _ = g.seal(&n, b"", &mut data);
    }
    let a = t1.elapsed().as_micros().max(1) as u64;
    (2_000_000 / c, 2_000_000 / a)
}

/// The web window's containment: the addresses and names it never connects to.
fn containment(t: &mut T) {
    use std::net::IpAddr;
    let local = |a: &str| a.parse::<IpAddr>().map(|ip| crate::web::local_address(&ip)).unwrap_or(false);
    let public = |a: &str| a.parse::<IpAddr>().map(|ip| !crate::web::local_address(&ip)).unwrap_or(false);
    let mut list = |name: &str, items: &[&str], f: &dyn Fn(&str) -> bool| {
        let bad: Vec<&str> = items.iter().copied().filter(|a| !f(a)).collect();
        t.ok(bad.is_empty(), &format!("{} (not so: {:?})", name, bad));
    };
    list("this device's and local IPv4 addresses refused", &["127.0.0.1", "127.9.9.9", "10.1.2.3", "172.16.0.1", "172.31.255.254", "192.168.1.1", "169.254.1.1", "100.64.0.1", "100.127.255.254", "0.0.0.0", "0.1.2.3", "255.255.255.255", "224.0.0.1", "192.0.0.1", "240.0.0.1"], &local);
    list("internet IPv4 addresses allowed", &["1.1.1.1", "93.184.215.14", "172.32.0.1", "172.15.255.255", "100.128.0.1", "100.63.255.255", "192.169.0.1", "11.0.0.1"], &public);
    list("this device's and local IPv6 addresses refused, a local v4 inside one too", &["::1", "::", "fe80::1", "fc00::1", "fd12:3456::1", "fec0::1", "ff02::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::127.0.0.1", "::192.168.0.1", "64:ff9b::a00:1", "64:ff9b::7f00:1", "64:ff9b:1::1", "2002:c0a8:101::1", "2002:7f00:1::1"], &local);
    list("internet IPv6 addresses allowed", &["2606:4700:4700::1111", "2a00:1450:4001::200e", "::ffff:8.8.8.8", "64:ff9b::808:808", "2002:808:808::1"], &public);
    list("local names refused before any lookup", &["localhost", "LOCALHOST.", "a.localhost", "printer.local", "router.home.arpa", "svc.internal", "nas.lan", "127.0.0.1", "[::1]", "[fe80::1]"], &crate::web::local_name);
    list("internet names allowed", &["example.com", "local.example.com", "localhost.example.com", "lan.org", "internal.example", "1.1.1.1", "[2606:4700:4700::1111]"], &|h: &str| !crate::web::local_name(h) && !crate::web::dotless(h));
    list("one-label names are not internet addresses", &["router", "hom3", "intranet."], &crate::web::dotless);
    // why a site could not be reached: an IPv6 address with no route here (it fails at once)
    // does not hide why the IPv4 one failed; no route at all is said as no internet
    use std::io::Error as E;
    use std::net::SocketAddr as A;
    let v4: A = "34.223.124.45:80".parse().unwrap_or_else(|_| A::from(([1, 1, 1, 1], 80)));
    let v6: A = "[2600:1f14:1f5:2c00::1]:80".parse().unwrap_or_else(|_| A::from(([1, 1, 1, 1], 80)));
    let said = crate::web::why_net_all(&[(v4, E::from_raw_os_error(110)), (v6, E::from_raw_os_error(101))], "neverssl.com", 80);
    t.ok(said.starts_with("neverssl.com did not answer (port 80, ") && said.contains("34.223.124.45: no answer in") && said.contains("2600:1f14:1f5:2c00::1: no route from here"), &format!("no answer at IPv4 is said first, IPv6's missing route after it ({})", said));
    let said = crate::web::why_net_all(&[(v6, E::from_raw_os_error(101)), (v4, E::from_raw_os_error(111))], "site.test", 443);
    t.ok(said.starts_with("site.test refused the connection (port 443)."), &format!("a refusal leads whatever the order ({})", said));
    let said = crate::web::why_net_all(&[(v4, E::from_raw_os_error(101)), (v6, E::from_raw_os_error(101))], "site.test", 443);
    t.ok(said.starts_with("No internet: this device has no route out."), &format!("no route at any address: no internet ({})", said));
    let said = crate::web::why_net_all(&[(v4, E::from_raw_os_error(110))], "site.test", 80);
    t.ok(said == format!("site.test did not answer (port 80, {} s).", crate::web::CONNECT_S), &format!("one address: the reason alone ({})", said));
}

pub fn run(dir: &str) -> (usize, Vec<String>) {
    let mut t = T { n: 0, bad: Vec::new() };
    hashes(&mut t);
    x25519(&mut t);
    chacha(&mut t);
    aes(&mut t);
    ecdh(&mut t);
    signatures(&mut t, dir);
    certs(&mut t, dir);
    containment(&mut t);
    (t.n, t.bad)
}
