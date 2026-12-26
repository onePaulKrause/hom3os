#!/usr/bin/env python3
"""Dev check (run where Pillow and fontTools exist; not part of tools/build.sh):
the reference inflate against zlib, the PNG decoder against Pillow on Noto Color Emoji,
and the emoji reader against fontTools on every mapped character.
    python3 model/check_media.py fonts/NotoColorEmoji.ttf"""
import io, os, random, sys, zlib
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import inflate_model as I, png_model as P, emoji_model as E, ttf_model as T
from PIL import Image
from fontTools.ttLib import TTFont

path = sys.argv[1]
random.seed(7)
n = 0
for size in (0, 1, 100, 70000):
    for data in (os.urandom(size), (b"HOM3 " * size)[:size]):
        for lvl in (0, 1, 6, 9):
            assert bytes(I.zlib_decompress(zlib.compress(data, lvl))) == data
            n += 1
print("inflate: %d streams identical to zlib" % n)
face = T.Face(open(path, "rb").read())
em = E.Emoji(face)
t = TTFont(path)
data, order, cmap = t["CBDT"].strikeData[0], t.getGlyphOrder(), t.getBestCmap()
ok_bm = ok_none = 0
for cp in sorted(cmap):
    gid = face.glyph_index(cp)
    assert gid == order.index(cmap[cp])
    got = em.png(gid)
    if cmap[cp] not in data:
        assert got is None
        ok_none += 1
        continue
    (h, w, bx, by, adv), png = got
    m = data[cmap[cp]].metrics
    assert png == data[cmap[cp]].imageData and (h, w, bx, by, adv) == (m.height, m.width, m.BearingX, m.BearingY, m.Advance)
    ok_bm += 1
print("emoji: %d characters agree with fontTools (%d bitmaps, %d without)" % (ok_bm + ok_none, ok_bm, ok_none))
pngs = [data[cmap[cp]].imageData for cp in random.sample([c for c in cmap if cmap[c] in data], 300)]
for png in pngs:
    w, h, rgba = P.decode(png)
    assert bytes(rgba) == Image.open(io.BytesIO(png)).convert("RGBA").tobytes()
print("png: %d emoji images identical to Pillow" % len(pngs))


# ---- JPEG: the reference decoder against Pillow (a tolerance: different IDCT rounding)
import jpeg_model as JPM
from PIL import ImageDraw, ImageFilter
random.seed(5)
def _photo(w, h):
    im = Image.new("RGB", (w, h)); d = ImageDraw.Draw(im)
    for i in range(30):
        x0, y0 = random.randrange(w), random.randrange(h)
        d.ellipse([x0, y0, x0 + random.randrange(1, w + 6), y0 + random.randrange(1, h + 6)],
                  fill=(random.randrange(256), random.randrange(256), random.randrange(256)))
    return im.filter(ImageFilter.GaussianBlur(1.2))
means, worst, n = [], 0, 0
for (w, h) in [(64, 48), (121, 77), (200, 150), (17, 9), (320, 240), (1, 1)]:
    base = _photo(w, h)
    for img, kw in [(base, dict(quality=q, subsampling=s)) for q in (40, 85, 95) for s in (0, 1, 2)] + [(base.convert("L"), dict(quality=85))]:
        b = io.BytesIO(); img.save(b, "JPEG", **kw); data = b.getvalue()
        ref = Image.open(io.BytesIO(data)).convert("RGBA").tobytes()
        _w, _h, got = JPM.decode(data)
        dif = [abs(a - c) for a, c in zip(ref, got)]
        means.append(sum(dif) / len(dif)); worst = max(worst, max(dif)); n += 1
assert sum(means) / len(means) < 0.6, sum(means) / len(means)
print("jpeg: %d files against Pillow, mean abs difference %.2f per channel (worst single %d)" % (n, sum(means) / len(means), worst))
b = io.BytesIO(); _photo(40, 30).save(b, "JPEG", progressive=True)
try:
    JPM.decode(b.getvalue()); raise SystemExit("progressive was decoded")
except JPM.JpegError:
    print("jpeg: progressive refused (alt text shown)")
print("MEDIA CHECKS PASS")
