#!/bin/sh
# Test certificates, their keys and signatures for the web window's checks, made with openssl in a
# folder of their own. tools/build.sh makes them anew for every run, so no key is kept in this
# repository. Nothing trusts them but those checks.
#   sh tools/mkwebfixtures.sh FOLDER      (FOLDER must not exist yet)
set -e
[ -n "$1" ] || { echo "usage: sh tools/mkwebfixtures.sh FOLDER"; exit 2; }
mkdir "$1"
cd "$1"
P256="ec -pkeyopt ec_paramgen_curve:P-256"
P384="ec -pkeyopt ec_paramgen_curve:P-384"

root() { # name, kind of key, subject, digest: a root that signs itself
  openssl req -x509 -newkey $2 -nodes -keyout "$1.key" -out "$1.pem" -days 7300 -subj "$3" "-$4" \
    -addext "basicConstraints=critical,CA:true" -addext "keyUsage=critical,keyCertSign,cRLSign"
}
issuer_ext() { # name constraints, or nothing
  printf '[v3]\nbasicConstraints=critical,CA:true,pathlen:0\nkeyUsage=critical,keyCertSign,cRLSign\nsubjectKeyIdentifier=hash\n%s\n' "$1" > ext.cnf
}
site_ext() { # key usage, names
  printf '[v3]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,%s\nextendedKeyUsage=serverAuth\nsubjectAltName=%s\n' "$1" "$2" > ext.cnf
}
sign() { # name, kind of key, subject, who signs, digest, more options: with what ext.cnf says
  openssl req -new -newkey $2 -nodes -keyout "$1.key" -out "$1.csr" -subj "$3"
  openssl x509 -req -in "$1.csr" -CA "$4.pem" -CAkey "$4.key" -CAcreateserial -out "$1.pem" -days 7000 \
    -extfile ext.cnf -extensions v3 "-$5" $6
}

# two roots the checks trust, and one they do not
root rootR "rsa:4096" "/O=HOM3 Test/CN=HOM3 Test Root R" sha256
root rootE "$P384" "/O=HOM3 Test/CN=HOM3 Test Root E" sha384
root rootX "$P256" "/O=Nobody/CN=Untrusted Root X" sha256
cat rootR.pem rootE.pem > roots.pem

# issuers below them, the last one for names under allowed.test only
issuer_ext ""
sign intE "$P256" "/O=HOM3 Test/CN=HOM3 Test EC Issuer" rootE sha384
sign intR "$P384" "/O=HOM3 Test/CN=HOM3 Test Mixed Issuer" rootR sha384
issuer_ext "nameConstraints=critical,permitted;DNS:allowed.test"
sign intN "$P256" "/O=HOM3 Test/CN=HOM3 Test Constrained Issuer" rootE sha384

# sites: each kind of key and signature, one from the root nobody trusts, one outside its
# issuer's names
site_ext "digitalSignature,keyEncipherment" "DNS:site.test,DNS:*.site.test"
sign leafR "rsa:2048" "/CN=site.test" rootR sha256
site_ext "digitalSignature,keyEncipherment" "DNS:pss.site.test"
sign leafP "rsa:2048" "/CN=pss.site.test" rootR sha256 "-sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:-1"
site_ext "digitalSignature" "DNS:ec.site.test"
sign leafE "$P256" "/CN=ec.site.test" intE sha256
site_ext "digitalSignature" "DNS:mixed.site.test"
sign leafM "$P384" "/CN=mixed.site.test" intR sha384
site_ext "digitalSignature" "DNS:rogue.site.test"
sign leafX "$P256" "/CN=rogue.site.test" rootX sha256
site_ext "digitalSignature" "DNS:ok.allowed.test"
sign leafNok "$P256" "/CN=ok.allowed.test" intN sha256
site_ext "digitalSignature" "DNS:evil.test"
sign leafNbad "$P256" "/CN=evil.test" intN sha256

# the chains as a server sends them, the site first
cat leafE.pem intE.pem > chainE.pem
cat leafM.pem intR.pem > chainM.pem
cat leafNok.pem intN.pem > chainNok.pem
cat leafNbad.pem intN.pem > chainNbad.pem

# signatures over one message, with the public keys to check them by
printf 'hom3 web window' > msg.bin
openssl pkey -in leafR.key -pubout -outform DER -out rsa.spki
openssl dgst -sha256 -sign leafR.key -out rsa_pkcs1_sha256.sig msg.bin
openssl dgst -sha256 -sign leafR.key -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:32 -out rsa_pss_sha256.sig msg.bin
openssl dgst -sha384 -sign leafR.key -sigopt rsa_padding_mode:pss -sigopt rsa_pss_saltlen:48 -out rsa_pss_sha384.sig msg.bin
openssl pkey -in leafE.key -pubout -outform DER -out p256.spki
openssl dgst -sha256 -sign leafE.key -out p256_sha256.sig msg.bin
openssl pkey -in leafM.key -pubout -outform DER -out p384.spki
openssl dgst -sha384 -sign leafM.key -out p384_sha384.sig msg.bin
rm -f ext.cnf ./*.csr ./*.srl
