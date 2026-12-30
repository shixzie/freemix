"""axe-core for the scripts that look at pages in Chromium."""
import hashlib, os, sys, tarfile
from web_cdp import check

FILE = os.path.join(os.environ.get("FM_PEERS") or "/var/tmp/fm-peers", "axe-core", "axe.tgz")
LOOK = """(async()=>{const r=await axe.run(document,{resultTypes:['violations'],runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa','best-practice']});
return {passes:r.passes.length,doubt:r.incomplete.map(v=>v.id),bad:r.violations.map(v=>v.id+': '+v.help+' ['+v.nodes.length+'] '+v.nodes.slice(0,2).map(n=>n.html.slice(0,160)+' '+(n.any[0]?n.any[0].message:'').slice(0,140)).join(' | '))}})()"""


def axe():
    """The tool itself, which tools/ci/peers.sh fetched, checked against its published digest. The shell script asks whether it is there."""
    with open("tools/ci/peers.tsv", encoding="utf-8") as f:
        want = next(row[3] for row in (line.rstrip("\n").split("\t") for line in f) if row[0] == "axe-core")
    with open(FILE, "rb") as f:
        check("axe-core is the published one", hashlib.file_digest(f, "sha512").hexdigest() == want)
    with tarfile.open(FILE) as t:
        return t.extractfile("package/axe.min.js").read().decode()
