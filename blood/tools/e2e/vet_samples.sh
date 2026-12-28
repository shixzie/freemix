#!/bin/sh
# Costs of the input checker with files that other programs made: presentations by LibreOffice, fonts as Debian ships
# them, a title of ours. Linux with root: installs LibreOffice and fonts. Then the whole of vet_daemon.sh runs with them.
. tools/e2e/lib.sh
need_binary freemixd
command -v soffice >/dev/null 2>&1 || { apt-get update && apt-get install -y --no-install-recommends libreoffice-impress; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install LibreOffice"
apt-get install -y --no-install-recommends fonts-dejavu-core fonts-noto-core fonts-noto-cjk >>"$FM_WORK/apt.log" 2>&1 || fail "cannot install fonts"
export FM_VET_SAMPLES="$FM_WORK/samples" HOME="$FM_WORK/home"
mkdir -p "$FM_VET_SAMPLES" "$HOME"
# Two hundred slides of text, which LibreOffice then writes in each format.
python3 - "$FM_WORK/slides200.fodp" <<'END'
import sys
names = "office:urn:oasis:names:tc:opendocument:xmlns:office:1.0 draw:urn:oasis:names:tc:opendocument:xmlns:drawing:1.0 text:urn:oasis:names:tc:opendocument:xmlns:text:1.0 svg:urn:oasis:names:tc:opendocument:xmlns:svg-compatible:1.0 style:urn:oasis:names:tc:opendocument:xmlns:style:1.0"
page = '<draw:page draw:name="p%d" draw:master-page-name="M"><draw:frame svg:x="2cm" svg:y="2cm" svg:width="22cm" svg:height="12cm"><draw:text-box>%s</draw:text-box></draw:frame></draw:page>'
lines = lambda n: "".join("<text:p>Slide %d, line %d: Grüße, états, عربي</text:p>" % (n, k) for k in range(8))
with open(sys.argv[1], "w", encoding="utf-8") as f:
    f.write('<?xml version="1.0" encoding="UTF-8"?><office:document %s office:version="1.3" office:mimetype="application/vnd.oasis.opendocument.presentation">' % " ".join('xmlns:%s="%s"' % tuple(n.split(":", 1)) for n in names.split()))
    f.write('<office:automatic-styles><style:page-layout style:name="L"/></office:automatic-styles><office:master-styles><style:master-page style:name="M" style:page-layout-name="L"/></office:master-styles>')
    f.write("<office:body><office:presentation>%s</office:presentation></office:body></office:document>" % "".join(page % (n, lines(n)) for n in range(1, 201)))
END
shows=/usr/lib/libreoffice/share/template/common/presnt
for format in odp pptx pdf; do
    for from in "$shows/DNA.otp" "$shows/Vivid.otp" "$shows/Portfolio.otp" "$FM_WORK/slides200.fodp"; do
        soffice --headless --convert-to "$format" --outdir "$FM_VET_SAMPLES" "$from" >>"$FM_WORK/office.log" 2>&1 || fail "LibreOffice: $(tail -3 "$FM_WORK/office.log")"
    done
done
[ "$(ls "$FM_VET_SAMPLES" | wc -l)" = 12 ] || fail "LibreOffice did not write all files: $(tail -3 "$FM_WORK/office.log")"
cp /usr/share/fonts/truetype/dejavu/DejaVuSans.ttf /usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf /usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc "$FM_VET_SAMPLES/"
cp tools/e2e/vet_scorebug.fmtitle "$FM_VET_SAMPLES/"
grep -m1 'model name' /proc/cpuinfo || uname -m
. tools/e2e/vet_daemon.sh
