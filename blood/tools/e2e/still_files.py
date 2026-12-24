"""Writes pictures with real encoders, and what each must look like, for still_reference.sh.

The wanted pixels come from littleCMS (relative colorimetric, no black point compensation) working on the samples that
the same encoder's own library reads back, so a lossy file is judged by its real contents.
Usage: still_files.py WORK SEED
"""
import ctypes, ctypes.util, io, json, os, struct, subprocess, sys, zlib
import numpy as np
import tifffile
from PIL import Image, ImageCms

WORK = sys.argv[1]
DIR = os.path.join(WORK, "pictures")
os.makedirs(DIR, exist_ok=True)
RNG = np.random.default_rng(int(sys.argv[2]))
CASES = []

# --- littleCMS -------------------------------------------------------------------------------------------------------
# Called directly, because Pillow has no 16-bit colour.
LCMS = ctypes.CDLL(ctypes.util.find_library("lcms2") or "liblcms2.so.2")
P, U = ctypes.c_void_p, ctypes.c_uint32
LCMS.cmsOpenProfileFromMem.restype = P
LCMS.cmsOpenProfileFromMem.argtypes = [ctypes.c_char_p, U]
LCMS.cmsCreate_sRGBProfile.restype = P
LCMS.cmsCreateTransform.restype = P
LCMS.cmsCreateTransform.argtypes = [P, U, P, U, U, U]
LCMS.cmsDoTransform.argtypes = [P, P, P, U]
LCMS.cmsDeleteTransform.argtypes = [P]
LCMS.cmsCloseProfile.argtypes = [P]
FORMATS = {1: (3 << 16) | (1 << 3), 3: (4 << 16) | (3 << 3), 4: (6 << 16) | (4 << 3)}


def lcms(profile, samples):
    """uint8 or uint16 samples of shape (h, w, channels) to 8-bit sRGB."""
    channels = samples.shape[2]
    wide = samples.dtype == np.uint16
    source = LCMS.cmsOpenProfileFromMem(profile, len(profile))
    target = LCMS.cmsCreate_sRGBProfile()
    assert source and target, "littleCMS cannot open the profile"
    # No optimisation and no cache: these trade accuracy for speed.
    t = LCMS.cmsCreateTransform(source, FORMATS[channels] | (2 if wide else 1), target, FORMATS[3] | 1, 1, 0x0100 | 0x0040)
    assert t, "littleCMS cannot connect the profile"
    given = np.ascontiguousarray(samples)
    out = np.zeros(samples.shape[:2] + (3,), np.uint8)
    LCMS.cmsDoTransform(t, given.ctypes.data, out.ctypes.data, samples.shape[0] * samples.shape[1])
    LCMS.cmsDeleteTransform(t)
    LCMS.cmsCloseProfile(source)
    LCMS.cmsCloseProfile(target)
    return out


# --- profiles --------------------------------------------------------------------------------------------------------
def s15(v): return struct.pack(">i", round(v * 65536))
def xyz(v): return b"XYZ \0\0\0\0" + b"".join(map(s15, v))
def curv(v): return b"curv\0\0\0\0" + struct.pack(">I", len(v)) + b"".join(struct.pack(">H", x) for x in v)
def para(k, p): return b"para\0\0\0\0" + struct.pack(">HH", k, 0) + b"".join(map(s15, p))
def pad(b): return b + b"\0" * (-len(b) % 4)


def profile(version, space, pcs, tags, kind=b"mntr"):
    at, table, body = 132 + 12 * len(tags), b"", b""
    for name, data in tags:
        table += name + struct.pack(">II", at + len(body), len(data))
        body += pad(data)
    head = struct.pack(">I", at + len(body)) + b"\0" * 4 + bytes([version, 0, 0, 0]) + kind + space + pcs
    head += b"\0" * 12 + b"acsp" + b"\0" * 28 + b"".join(map(s15, (0.9642, 1.0, 0.8249)))
    return head.ljust(128, b"\0") + struct.pack(">I", len(tags)) + table + body


def matrix(version, r, g, b, tone):
    names = [b"rXYZ", b"gXYZ", b"bXYZ"]
    return profile(version, b"RGB ", b"XYZ ", [(n, xyz(v)) for n, v in zip(names, (r, g, b))]
                   + [(n, tone) for n in (b"rTRC", b"gTRC", b"bTRC")])


SRGB_TONE = para(3, [2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045])
SRGB = [(0.43604, 0.22249, 0.01392), (0.38512, 0.71690, 0.09706), (0.14305, 0.06061, 0.71393)]
P3 = [(0.51512, 0.24120, -0.00105), (0.29198, 0.69225, 0.04189), (0.15710, 0.06657, 0.78407)]
ADOBE = [(0.60974, 0.31111, 0.01947), (0.20528, 0.62567, 0.06087), (0.14919, 0.06322, 0.74457)]
PROPHOTO = [(0.79767, 0.28804, 0.0), (0.13519, 0.71188, 0.0), (0.03134, 0.00009, 0.82491)]


def smooth_table(old, inputs, side, lab):
    """A device-like colour table: inks or lights mixed into Lab, on a grid."""
    axes = np.meshgrid(*[np.linspace(0, 1, side)] * inputs, indexing="ij")
    if inputs == 4:
        c, m, y, k = axes
        light = (1 - 0.75 * k) * np.stack([1 - 0.9 * c, 1 - 0.85 * m, 1 - 0.8 * y])
    else:
        light = np.stack(axes) ** 1.9
    x = 0.4360 * light[0] + 0.3851 * light[1] + 0.1431 * light[2]
    v = 0.2225 * light[0] + 0.7169 * light[1] + 0.0606 * light[2]
    z = 0.0139 * light[0] + 0.0971 * light[1] + 0.7141 * light[2]
    if not lab:
        return np.stack([x, v, z], -1).reshape(-1) * 32768 / 65535
    f = [np.cbrt(np.maximum(q / w, 0.009)) for q, w in ((x, 0.9642), (v, 1.0), (z, 0.8249))]
    L, a, b = 116 * f[1] - 16, 500 * (f[0] - f[1]), 200 * (f[1] - f[2])
    if old:
        return np.stack([L * 652.8 / 65535, (a + 128) * 256 / 65535, (b + 128) * 256 / 65535], -1).reshape(-1)
    return np.stack([L / 100, (a + 128) / 255, (b + 128) / 255], -1).reshape(-1)


EYE = b"".join(s15(1 if i % 4 == 0 else 0) for i in range(9))
def u16(v): return (np.clip(v, 0, 1) * 65535 + 0.5).astype(">u2").tobytes()
def u8(v): return (np.clip(v, 0, 1) * 255 + 0.5).astype(np.uint8).tobytes()


def mft2(space, inputs, side):
    ramp = np.linspace(0, 1, 64)
    body = b"mft2\0\0\0\0" + bytes([inputs, 3, side, 0]) + EYE + struct.pack(">HH", 64, 2) + u16(ramp ** 1.1) * inputs
    body += u16(smooth_table(True, inputs, side, True)) + struct.pack(">HH", 0, 65535) * 3
    return profile(2, space, b"Lab ", [(b"A2B0", body)], b"prtr")


def mft1(space, inputs, side):
    ramp = bytes(range(256))
    body = b"mft1\0\0\0\0" + bytes([inputs, 3, side, 0]) + EYE + ramp * inputs
    return profile(2, space, b"Lab ", [(b"A2B0", body + u8(smooth_table(False, inputs, side, True)) + ramp * 3)], b"prtr")


def mab(space, inputs, side, lab):
    parts, places = b"", []
    grid = bytes([side] * inputs).ljust(16, b"\0") + bytes([2, 0, 0, 0]) + u16(smooth_table(False, inputs, side, lab))
    eye = b"".join(map(s15, [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0]))
    for part in (pad(curv([])) * 3, eye, pad(para(0, [1.0])) * 3, pad(grid), pad(para(0, [1.05])) * inputs):
        places.append(32 + len(parts))
        parts += part
    body = b"mAB \0\0\0\0" + bytes([inputs, 3, 0, 0]) + struct.pack(">5I", *places) + parts
    return profile(4, space, b"Lab " if lab else b"XYZ ", [(b"A2B0", body)], b"prtr")


def both_tables():
    """Two tables that differ, so that taking the wrong one shows."""
    one, two = mft1(b"RGB ", 3, 9), mft2(b"RGB ", 3, 9)
    def tag(p): return p[struct.unpack(">I", p[136:140])[0]:][:struct.unpack(">I", p[140:144])[0]]
    flat = bytearray(tag(one))
    flat[48 + 768:48 + 768 + 9 ** 3 * 3] = bytes([128]) * (9 ** 3 * 3)
    return profile(2, b"RGB ", b"Lab ", [(b"A2B0", bytes(flat)), (b"A2B1", tag(two))], b"prtr")


RGB = {
    "srgb-v4": matrix(4, *SRGB, SRGB_TONE),
    "display-p3": matrix(4, *P3, SRGB_TONE),
    "adobe-like": matrix(2, *ADOBE, curv([0x233])),
    "prophoto-like": matrix(2, *PROPHOTO, curv([0x1CD])),
    "table-curve": matrix(2, *P3, curv([round(65535 * (i / 1023) ** 2.4) for i in range(1024)])),
    "para-0": matrix(4, *ADOBE, para(0, [2.2])),
    "para-1": matrix(4, *ADOBE, para(1, [2.4, 1 / 1.05, 0.05 / 1.05])),
    "para-2": matrix(4, *ADOBE, para(2, [2.4, 0.95, 0.03, 0.01])),
    "para-4": matrix(4, *ADOBE, para(4, [2.4, 1 / 1.055, 0.055 / 1.055, 1 / 12.92, 0.04045, 0.0, 0.0])),
    "table-8": mft1(b"RGB ", 3, 17), "table-16": mft2(b"RGB ", 3, 17),
    "table-new-lab": mab(b"RGB ", 3, 9, True), "table-new-xyz": mab(b"RGB ", 3, 9, False),
    "table-of-two": both_tables(),
}
GRAY = {"gray-1.8": profile(2, b"GRAY", b"XYZ ", [(b"kTRC", curv([0x1CD]))]),
        "gray-lab": profile(2, b"GRAY", b"Lab ", [(b"kTRC", curv([0x140]))])}
INK = {"ink-8": mft1(b"CMYK", 4, 7), "ink-16": mft2(b"CMYK", 4, 7), "ink-new": mab(b"CMYK", 4, 6, True)}
SYSTEM = {}


def system_profiles():
    """Profiles that other people made."""
    for top in ("/usr/share/color/icc",):
        for folder, _, names in os.walk(top):
            for name in sorted(names):
                data = open(os.path.join(folder, name), "rb").read()
                if len(data) < 4 << 20 and data[36:40] == b"acsp" and data[16:20] in (b"RGB ", b"CMYK", b"GRAY") and data[12:16] in (b"mntr", b"prtr", b"scnr", b"spac"):
                    SYSTEM[name] = (data[16:20], data)


# --- pictures --------------------------------------------------------------------------------------------------------
W, H = 77, 53


def picture(channels, wide=False, w=W, h=H):
    """Ramps in one half and noise in the other."""
    y, x = np.mgrid[0:h, 0:w]
    v = np.stack([x / (w - 1), y / (h - 1), (x + y) / (w + h - 2), (w - 1 - x) / (w - 1)][:channels], -1)
    v[h // 2:] = RNG.random((h - h // 2, w, channels))
    return (v * (65535 if wide else 255) + 0.5).astype(np.uint16 if wide else np.uint8)


def case(name, path, rgb, alpha=None, profile="ConvertedToSrgb", loss=None, limit=1, pages=1):
    want = np.dstack([rgb, np.full(rgb.shape[:2], 255, np.uint8) if alpha is None else alpha])
    np.save(path + ".npy", want)
    CASES.append({"name": name, "file": path, "profile": profile, "loss": loss, "limit": limit, "pages": pages})


def at(name): return os.path.join(DIR, name.replace(" ", "-").replace("/", "-"))


def run(*args):
    done = subprocess.run(args, capture_output=True, text=True)
    assert done.returncode == 0, "%s: %s" % (" ".join(args), done.stderr[-400:])


def chunk(name, data): return struct.pack(">I", len(data)) + name + data + struct.pack(">I", zlib.crc32(name + data))


def with_chunks(path, chunks):
    data = open(path, "rb").read()
    open(path, "wb").write(data[:33] + b"".join(chunks) + data[33:])


def raw_png(path, samples, icc=None):
    """16-bit colour, which Pillow cannot write: ImageMagick and libpng do it."""
    h, w, n = samples.shape
    kind = {1: "gray", 3: "rgb"}[n]
    source = path + ".raw"
    open(source, "wb").write(samples.astype(">u2").tobytes())
    run("magick" if MAGICK7 else "convert", "-size", "%dx%d" % (w, h), "-depth", "16", "-endian", "MSB", kind + ":" + source,
        "-define", "png:exclude-chunks=all", "-strip", "PNG%d:%s" % (64 if n == 4 else 48, path) if n == 3 else "png:" + path)
    if icc:
        with_chunks(path, [chunk(b"iCCP", b"p\0\0" + zlib.compress(icc))])
    assert open(path, "rb").read()[24] == 16, "ImageMagick wrote another depth"


MAGICK7 = subprocess.run(["which", "magick"], capture_output=True).returncode == 0
system_profiles()

# Every profile in a lossless file.
for name, icc in RGB.items():
    s = picture(3)
    path = at("png %s.png" % name)
    Image.fromarray(s).save(path, icc_profile=icc)
    if name == "srgb-v4":
        case("PNG " + name, path, s, profile="EmbeddedSrgb", limit=0)
    else:
        case("PNG " + name, path, lcms(icc, s))
for name, icc in GRAY.items():
    s = picture(1)
    path = at("png %s.png" % name)
    Image.fromarray(s[..., 0]).save(path, icc_profile=icc)
    case("PNG " + name, path, lcms(icc, s))
for name, (space, icc) in SYSTEM.items():
    n = {b"RGB ": 3, b"GRAY": 1, b"CMYK": 4}[space]
    s = picture(n)
    path = at("system %s.tif" % name)
    Image.fromarray(s[..., 0] if n == 1 else s, {1: "L", 3: "RGB", 4: "CMYK"}[n]).save(path, icc_profile=icc)
    case("TIFF with " + name, path, lcms(icc, s), profile=None)

# Alpha stays as it is; palettes and 16 bits convert too.
s, a = picture(3), picture(1)[..., 0]
path = at("alpha.png")
Image.fromarray(np.dstack([s, a])).save(path, icc_profile=RGB["display-p3"])
case("PNG with alpha", path, lcms(RGB["display-p3"], s), a)
q = Image.fromarray(s).quantize(64)
path = at("palette.png")
q.save(path, icc_profile=RGB["adobe-like"])
case("PNG with a palette", path, lcms(RGB["adobe-like"], np.asarray(Image.open(path).convert("RGB"))))
for name in ("prophoto-like", "display-p3"):
    s = picture(3, True)
    path = at("deep %s.png" % name)
    raw_png(path, s, RGB[name])
    case("16-bit PNG " + name, path, lcms(RGB[name], s))
s = picture(3, True)
path = at("deep interlaced.png")
raw_png(path, s)
run("magick" if MAGICK7 else "convert", path, "-interlace", "PNG", "-define", "png:exclude-chunks=all", "PNG48:" + path)
assert open(path, "rb").read()[28] == 1
with_chunks(path, [chunk(b"iCCP", b"p\0\0" + zlib.compress(RGB["prophoto-like"]))])
case("16-bit interlaced PNG", path, lcms(RGB["prophoto-like"], s))

# PNG's own colour chunks and which one wins.
P3_XY = struct.pack(">8I", 31270, 32900, 68000, 32000, 26500, 69000, 15000, 6000)
P3_GAMMA = matrix(4, *P3, para(0, [2.2]))
s = picture(3)
ICCP = chunk(b"iCCP", b"p\0\0" + zlib.compress(RGB["prophoto-like"]))
for name, chunks, icc in (
    ("gamma and primaries", [chunk(b"gAMA", struct.pack(">I", 45455)), chunk(b"cHRM", P3_XY)], P3_GAMMA),
    ("gamma alone", [chunk(b"gAMA", struct.pack(">I", 55556))], matrix(4, *SRGB, para(0, [1.8]))),
    ("code points for Display P3", [chunk(b"cICP", bytes([12, 13, 0, 1]))], RGB["display-p3"]),
    ("code points over a profile", [chunk(b"cICP", bytes([12, 13, 0, 1])), ICCP], RGB["display-p3"]),
    ("a profile over sRGB and gamma", [ICCP, chunk(b"sRGB", b"\0"), chunk(b"gAMA", struct.pack(">I", 55556))], RGB["prophoto-like"]),
    ("sRGB over gamma", [chunk(b"sRGB", b"\0"), chunk(b"gAMA", struct.pack(">I", 55556))], None),
    ("PQ code points", [chunk(b"cICP", bytes([9, 16, 0, 1]))], None),
):
    path = at("chunks %s.png" % name)
    Image.fromarray(s).save(path)
    with_chunks(path, chunks)
    if icc:
        case("PNG: " + name, path, lcms(icc, s))
    elif name.startswith("PQ"):
        case("PNG: " + name, path, s, profile="IgnoredUnsupported", loss="tone curve", limit=0)
    else:
        case("PNG: " + name, path, s, profile="EmbeddedSrgb", limit=0)

# JPEG. The profile is applied to what libjpeg itself reads, which this decoder may miss by a step or two.
def jpeg(name, mode, samples, icc, limit, **options):
    path = at("jpeg %s.jpg" % name)
    Image.fromarray(samples, mode).save(path, icc_profile=icc, quality=95, **options)
    back = np.asarray(Image.open(path))
    case("JPEG " + name, path, lcms(icc, back.reshape(H, W, -1)), limit=limit)


def soft(channels):
    y, x = np.mgrid[0:H, 0:W]
    v = np.stack([x / (W - 1), y / (H - 1), (x + y) / (W + H - 2), 0.6 * (W - 1 - x) / (W - 1)][:channels], -1)
    return (v * 255 + 0.5).astype(np.uint8)


jpeg("display-p3", "RGB", soft(3), RGB["display-p3"], 2, subsampling=0)
jpeg("adobe-like progressive", "RGB", soft(3), RGB["adobe-like"], 2, progressive=True)
big = mft2(b"RGB ", 3, 33)
assert len(big) > 3 * 65536
jpeg("profile in %d parts" % (len(big) // 65519 + 1), "RGB", soft(3), big, 2, subsampling=0)
jpeg("gray", "L", soft(1)[..., 0], GRAY["gray-1.8"], 2)
jpeg("CMYK", "CMYK", soft(4), INK["ink-16"], 2)
jpeg("CMYK progressive", "CMYK", soft(4), INK["ink-8"], 2, progressive=True)
path = at("jpeg plain cmyk.jpg")
Image.fromarray(soft(4), "CMYK").save(path, quality=95)
back = 255 - np.asarray(Image.open(path)).astype(np.int64)
case("JPEG CMYK without a profile", path, ((back[..., :3] * back[..., 3:] * 2 + 255) // 510).astype(np.uint8), profile="None", loss="no colour profile", limit=1)
# YCCK, from ImageMagick with the inks of a TIFF.
source = at("ycck-source.tif")
Image.fromarray(soft(4), "CMYK").save(source, icc_profile=INK["ink-16"])
path = at("ycck.jpg")
run("magick" if MAGICK7 else "convert", source, "-quality", "95", "-sampling-factor", "1x1", path)
if Image.open(path).info.get("adobe_transform") == 2:
    case("JPEG YCCK", path, lcms(INK["ink-16"], np.asarray(Image.open(path))), limit=2)
else:
    print("NOTE ImageMagick wrote no YCCK")

# WebP.
path = at("webp.webp")
s = picture(3)
Image.fromarray(s).save(path, lossless=True, icc_profile=RGB["display-p3"])
case("WebP display-p3", path, lcms(RGB["display-p3"], s))

# --- TIFF layouts, written by libtiff --------------------------------------------------------------------------------
def tiff(name, samples, icc=None, args=(), **more):
    """`samples` in the plainest file, then through tiffcp for the layout."""
    first, path = at("source %s.tif" % name), at("tiff %s.tif" % name)
    # tiffcp splits planes in 8 bits only, so deeper ones are handed over split.
    write_tiff(first, samples, icc, split="separate" in args and samples.dtype == np.uint16, **more)
    run("tiffcp", *args, first, path)
    return path


def write_tiff(path, samples, icc=None, extra=None, split=False):
    """The plainest TIFF there is, so that any depth and sample count can be handed to tiffcp."""
    h, w, n = samples.shape
    wide = samples.dtype == np.uint16
    photometric = {1: 1, 3: 2, 4: 2 if extra else 5}[n]
    if split:
        samples = np.moveaxis(samples, 2, 0)
    data = samples.astype("<u2").tobytes() if wide else samples.tobytes()
    strips = n if split else 1
    size = len(data) // strips
    tags = [(256, 4, [w]), (257, 4, [h]), (258, 3, [16 if wide else 8] * n), (259, 3, [1]), (262, 3, [photometric]), (273, 4, [8 + i * size for i in range(strips)]),
            (277, 3, [n]), (278, 4, [h]), (279, 4, [size] * strips), (284, 3, [2 if split else 1])]
    if extra:
        tags.append((338, 3, [extra]))
    if icc:
        tags.append((34675, 7, icc))
    body = data + b"\0" * (len(data) % 2)
    entries = b""
    for tag, kind, values in tags:
        raw = bytes(values) if kind == 7 else b"".join(struct.pack("<H" if kind == 3 else "<I", v) for v in values)
        if len(raw) > 4:
            place = struct.pack("<I", 8 + len(body))
            body += raw + b"\0" * (len(raw) % 2)
        else:
            place = raw.ljust(4, b"\0")
        entries += struct.pack("<HHI", tag, kind, len(values)) + place
    open(path, "wb").write(b"II*\0" + struct.pack("<I", 8 + len(body)) + body + struct.pack("<H", len(tags)) + entries + b"\0" * 4)


def reread(source, args):
    """A separate reader, not built on libtiff. tiffcp treats 16-bit samples as bytes when it turns split strips into
    tiles, so such a file holds another picture than the one handed over. tifffile unpacks no LZW, so it is shown the same
    file without compression."""
    twin = at("twin.tif")
    run("tiffcp", "-c", "none", *args, at("source %s.tif" % source), twin)
    planes = tifffile.imread(twin)
    return np.ascontiguousarray(np.moveaxis(planes, 0, 2)).astype(np.uint16)


MIXED = []


def high(s): return (s >> 8).astype(np.uint8) if s.dtype == np.uint16 else s


for compression in ("none", "lzw", "lzw:2", "zip", "zip:2", "packbits"):
    for layout, args in (("strips", ["-s", "-r", "7"]), ("tiles", ["-t", "-w", "32", "-l", "16"]),
                         ("planar strips", ["-s", "-r", "5", "-p", "separate"]), ("planar tiles", ["-t", "-w", "16", "-l", "48", "-p", "separate"])):
        for wide in (False, True):
            for more in ([], ["-B"], ["-8"], ["-8", "-B"]):
                if len(more) and (layout == "strips") == wide:
                    continue
                s = picture(3, wide)
                name = "%s %s %d-bit%s" % (compression, layout, 16 if wide else 8, " " + " ".join(more) if more else "")
                path = tiff(name, s, args=["-c", compression] + args + more)
                if wide and layout == "planar tiles":
                    held = reread(name, args + more)
                    MIXED.append(not np.array_equal(held, s))
                    s = held
                case("TIFF " + name, path, high(s), profile="None", limit=0)
# Split 16-bit tiles by a writer that keeps the picture.
for order in ("<", ">"):
    for big in (False, True):
        for packing in (None, "zlib"):
            s = picture(3, True)
            name = "tifffile split 16-bit tiles %s %s %s" % ("II" if order == "<" else "MM", "big" if big else "classic", packing)
            path = at("tifffile %d %d %s.tif" % (order == "<", big, packing))
            tifffile.imwrite(path, np.moveaxis(s, 2, 0), photometric="rgb", planarconfig="separate", tile=(48, 16), byteorder=order, bigtiff=big, compression=packing)
            case("TIFF " + name, path, high(s), profile="None", limit=0)
for wide in (False, True):
    bits = 16 if wide else 8
    s = picture(3, wide)
    case("TIFF prophoto-like %d-bit tiles" % bits, tiff("prophoto %d" % bits, s, RGB["prophoto-like"], ["-c", "zip:2", "-t", "-w", "32", "-l", "32"]), lcms(RGB["prophoto-like"], s))
    s = picture(4, wide)
    split = ["-t", "-w", "32", "-l", "32", "-p", "separate"]
    path = tiff("cmyk %d" % bits, s, INK["ink-16"], ["-c", "lzw"] + split)
    case("TIFF CMYK %d-bit planar tiles" % bits, path, lcms(INK["ink-16"], reread("cmyk 16", split) if wide else s))
    case("TIFF CMYK new tables %d-bit" % bits, tiff("cmyk new %d" % bits, s, INK["ink-new"], ["-c", "zip"]), lcms(INK["ink-new"], s))
    top = 65535 if wide else 255
    k = s.astype(np.float64) / top
    case("TIFF CMYK %d-bit without a profile" % bits, tiff("cmyk bare %d" % bits, s, None, ["-c", "lzw"]),
         ((1 - k[..., :3]) * (1 - k[..., 3:]) * 255 + 0.5).astype(np.uint8), profile="None", loss="no colour profile")
    s = picture(1, wide)
    case("TIFF gray %d-bit" % bits, tiff("gray %d" % bits, s, GRAY["gray-1.8"], ["-c", "lzw:2", "-t", "-w", "16", "-l", "16"]), lcms(GRAY["gray-1.8"], s))
    # Straight alpha, and alpha already multiplied in.
    s = picture(4, wide)
    case("TIFF straight alpha %d-bit" % bits, tiff("straight %d" % bits, s, RGB["display-p3"], ["-c", "zip"], extra=2), lcms(RGB["display-p3"], s[..., :3].copy()), high(s[..., 3]))
    s[..., 3] = np.maximum(s[..., 3], top // 2)
    s[..., :3] = (s[..., :3].astype(np.uint64) * s[..., 3:] + top // 2) // top
    back = np.minimum(top, (s[..., :3].astype(np.uint64) * top + s[..., 3:] // 2) // s[..., 3:]).astype(s.dtype)
    case("TIFF premultiplied alpha %d-bit" % bits, tiff("premultiplied %d" % bits, s, RGB["display-p3"], ["-c", "zip", "-p", "separate"], extra=1), lcms(RGB["display-p3"], back), high(s[..., 3]))
s = picture(3)
path = at("pages.tif")
Image.fromarray(s).save(path, save_all=True, append_images=[Image.fromarray(picture(3)) for _ in range(4)], compression="tiff_lzw", icc_profile=RGB["display-p3"])
case("TIFF of five pages", path, lcms(RGB["display-p3"], s), pages=5)
im = Image.fromarray(s).quantize(64)
path = at("palette.tif")
im.save(path, icc_profile=RGB["adobe-like"], compression="packbits")
case("TIFF with a palette", path, lcms(RGB["adobe-like"], np.asarray(Image.open(path).convert("RGB"))))

json.dump(CASES, open(os.path.join(WORK, "cases.json"), "w"))
print("littleCMS %s, Pillow %s, %d files, %d profiles made by others" % (ImageCms.core.littlecms_version, Image.__version__, len(CASES), len(SYSTEM)))
if any(MIXED):
    print("NOTE tiffcp changed the picture in %d of %d split 16-bit files; tifffile says what they hold" % (sum(MIXED), len(MIXED)))
