"""axe-core for the scripts that look at pages in Chromium."""
import base64, hashlib, io, os, tarfile, urllib.request
from web_cdp import check

AXE = ("https://registry.npmjs.org/axe-core/-/axe-core-4.14.1.tgz", "FHfa+lmNjQZfJz1q8wKqIDwC6DExcHt/pkjNQb09a3NPjCKg2rhu5qb2S4r76ASyFNNtuFooJpZe37OgudVGtQ==")
LOOK = """(async()=>{const r=await axe.run(document,{resultTypes:['violations'],runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa','best-practice']});
return {passes:r.passes.length,doubt:r.incomplete.map(v=>v.id),bad:r.violations.map(v=>v.id+': '+v.help+' ['+v.nodes.length+'] '+v.nodes.slice(0,2).map(n=>n.html.slice(0,160)+' '+(n.any[0]?n.any[0].message:'').slice(0,140)).join(' | '))}})()"""


def axe():
    """The tool itself, checked against its published digest and kept out of the tree."""
    keep = os.path.join(os.path.dirname(os.environ["FM_WORK"]), "axe.tgz")
    if not os.path.exists(keep):
        with urllib.request.urlopen(AXE[0], timeout=60) as r, open(keep, "wb") as f:
            f.write(r.read())
    with open(keep, "rb") as f:
        raw = f.read()
    check("axe-core is the published one", base64.b64encode(hashlib.sha512(raw).digest()).decode() == AXE[1])
    with tarfile.open(fileobj=io.BytesIO(raw)) as t:
        return t.extractfile("package/axe.min.js").read().decode()
