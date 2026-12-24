"""The gateway pages in Arabic, in a language with long words, and in the browser's own language, in a real Chromium.

Everything is judged by the boxes that Chromium lays out: who stands left of whom, what leaves the screen, what is cut.
"""
import json, os, re, subprocess, sys
import web_cdp
from web_cdp import BIN, CHECKS, WORK, Failed, check, server, story, wait

PAGES = ["/", "/operator", "/inputs", "/status", "/whoami", "/tally", "/tally/1", "/tally?plain=1&live=0", "/replay", "/titles", "/titles?input=%d", "/mixer", "/mixer/buses"]
NAMES = {1: "كاميرا 1 (HDMI-2)", 2: "Cam <b> 2: عربي 4K", 3: "מצלמה 3!"}

# Neighbours on one line, inside every element that follows the page's direction. A pair counts as the order of its boxes.
ORDER = r"""(()=>{const seen=e=>{const r=e.getBoundingClientRect();return r.width>1&&r.height>1&&e.checkVisibility({visibilityProperty:true})};
  const out={good:0,bad:[]},rtl=document.documentElement.dir==='rtl';
  for(const p of document.querySelectorAll('body *')){
    const s=getComputedStyle(p);if(!seen(p)||(s.direction==='rtl')!==rtl||p.closest('bdi,svg,video'))continue;
    const kids=[...p.children].filter(k=>seen(k)&&getComputedStyle(k).position!=='absolute'&&getComputedStyle(k).position!=='fixed');
    for(let i=1;i<kids.length;i++){const a=[...kids[i-1].getClientRects()].pop(),b=kids[i].getClientRects()[0];if(!a||!b)continue;
      const same=Math.min(a.bottom,b.bottom)-Math.max(a.top,b.top)>Math.min(a.height,b.height)/2;if(!same)continue;
      const right=a.left+a.width/2<b.left+b.width/2;
      if(right!==rtl)out.good++;else out.bad.push(p.tagName+'.'+p.className+': '+kids[i-1].outerHTML.slice(0,60)+' / '+kids[i].outerHTML.slice(0,60));}}
  return out})()"""

# Where text begins: the gap before the first line of each block, on the side where reading starts and on the other.
STARTS = r"""(()=>{const rtl=document.documentElement.dir==='rtl',out={good:0,bad:[]};
  for(const e of document.querySelectorAll('h1,h2,h3,p,th,td,li,legend')){
    if(!e.checkVisibility()||!e.textContent.trim())continue;const s=getComputedStyle(e);if(s.textAlign==='center'||s.display.includes('flex'))continue;
    const r=document.createRange();r.selectNodeContents(e);const b=e.getBoundingClientRect();const t=[...r.getClientRects()].filter(x=>x.width>1)[0];if(!t||b.width-t.width<24)continue;
    const all=r.getBoundingClientRect(),left=all.left-b.left,right=b.right-all.right;
    if(rtl?right<=left+8:left<=right+8)out.good++;else out.bad.push(e.outerHTML.slice(0,90)+' '+Math.round(left)+' '+Math.round(right));}
  return out})()"""

# What leaves the screen or is cut off inside a control.
SPILL = r"""(()=>{const out=[],w=document.documentElement.clientWidth;if(document.scrollingElement.scrollWidth>w+1)out.push('page '+document.scrollingElement.scrollWidth+' > '+w);
  const rolls=e=>{for(let p=e.parentElement;p&&p!==document.body;p=p.parentElement){const o=getComputedStyle(p).overflowX;if(o==='auto'||o==='scroll')return true}return false};
  for(const e of document.querySelectorAll('body *')){if(!e.checkVisibility({visibilityProperty:true}))continue;const r=e.getBoundingClientRect(),s=getComputedStyle(e);
    if(r.width<2||r.height<2||s.clip!=='auto'||s.clipPath!=='none'||rolls(e))continue;
    // A link that waits off the screen until the keyboard reaches it.
    if(s.position==='absolute'||s.position==='fixed')continue;
    if(r.left<-1||r.right>w+1)out.push(e.outerHTML.slice(0,80)+' '+Math.round(r.left)+'..'+Math.round(r.right));
    if(/^(BUTTON|A|LABEL|SUMMARY)$/.test(e.tagName)&&s.overflowX!=='visible'&&e.scrollWidth>e.clientWidth+1)out.push('cut '+e.outerHTML.slice(0,80));}
  return out.slice(0,6)})()"""

# Each name of the show: whole, isolated, and no other text of its line stands inside it.
BIDI = r"""(()=>{const names=%s,out={seen:0,bad:[]};
  const boxes=n=>{const r=document.createRange();r.selectNodeContents(n);return [...r.getClientRects()].filter(x=>x.width>1)};
  const walk=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT),texts=[];while(walk.nextNode())if(walk.currentNode.data.trim()&&walk.currentNode.parentElement.checkVisibility())texts.push(walk.currentNode);
  for(const t of texts){if(!names.includes(t.data.trim()))continue;out.seen++;
    const own=t.parentElement,s=getComputedStyle(own);
    if(!/isolate|plaintext/.test(s.unicodeBidi)&&t.data.trim()!==own.textContent.trim())out.bad.push('not isolated '+own.outerHTML.slice(0,90));
    for(const o of texts){if(o===t)continue;for(const a of boxes(t))for(const b of boxes(o)){
      if(Math.min(a.right,b.right)-Math.max(a.left,b.left)>1&&Math.min(a.bottom,b.bottom)-Math.max(a.top,b.top)>Math.min(a.height,b.height)/2)out.bad.push(t.data+' overlaps '+o.data.slice(0,40));}}}
  return out})()"""

# Words that stayed English on an Arabic page, without names, keys and units.
LEFT = r"""(()=>{const skip=%s,out=new Set(),w=document.createTreeWalker(document.body,NodeFilter.SHOW_TEXT);
  while(w.nextNode()){const e=w.currentNode.parentElement;if(e.closest('script,style,bdi,[dir=auto],kbd,code,option,noscript')||!e.checkVisibility())continue;
    for(const x of w.currentNode.data.replace(/\w+_\w+/g,'').match(/[A-Za-z]{3,}/g)||[])if(!skip.includes(x))out.add(x+' <'+e.tagName+'> '+w.currentNode.data.trim().slice(0,50));}
  return [...out].slice(0,8)})()"""
KEPT = ["FreeMix", "Studio", "Tab", "Enter", "Escape", "Esc", "Shift", "Español", "Espa", "English", "asset", "SHA", "HTTPS", "localhost", "iPhone", "iPad", "Android", "JavaScript", "PIN", "HDMI", "fps"]


def po(tag, change, out):
    """A file made from the exported Spanish one, with every text changed."""
    text = open(os.path.join(WORK, "out", "es.po"), encoding="utf-8").read()
    made = []
    for block in text.split("\n\n"):
        many = re.search(r'^msgid_plural ((?:".*"\n?)+)', block, re.M)
        one = re.search(r'^msgid ((?:".*"\n?)+)', block, re.M).group(1)
        if 'msgid ""\nmsgstr' in block:
            made.append(block.replace("Language: es", "Language: " + tag))
            continue
        head = block[:re.search(r"^msgstr", block, re.M).start()]
        read = lambda field: "".join(json.loads(x) for x in re.findall(r'^".*"$', field, re.M))
        write = lambda s: json.dumps(change(s), ensure_ascii=False)
        made.append(head + ("msgstr[0] %s\nmsgstr[1] %s" % (write(read(one)), write(read(many.group(1)))) if many else "msgstr " + write(read(one))))
    with open(os.path.join(out, tag + ".po"), "w", encoding="utf-8") as f:
        f.write("\n\n".join(made) + "\n")


def long(text):
    """`Stop` as `Stoopstoop`: the length of German, in single words, and no value touched."""
    parts = re.split(r"(\{\{?\w+\}?\}|<[^>]*>|&\w+;)", text)
    grow = lambda m: re.sub(r"([aeiou])", r"\1\1", m.group(0)) + ("en" if len(m.group(0)) > 3 else "")
    return "".join(p if i % 2 else re.sub(r"[A-Za-z]{2,}", grow, p) for i, p in enumerate(parts))


def join(path, lang):
    return path + ("&" if "?" in path else "?") + "lang=" + lang


def run(browser, held):
    locale = os.path.join(WORK, "locale")
    os.makedirs(locale)
    done = subprocess.run([os.path.join(BIN, "freemix-verify"), "catalogs", "export", os.path.join(WORK, "out"), ".."], capture_output=True, text=True)
    if done.returncode:
        raise Failed("export: " + done.stderr[-400:])
    with open("locale/ar.po", "rb") as a, open(os.path.join(locale, "ar.po"), "wb") as b:
        b.write(a.read())
    po("de", long, locale)
    web_cdp.MORE[:] = ["--locale-dir", locale]
    show = server()
    held.append(show.stop)
    for number, name in NAMES.items():
        show.ask("rename %d %s" % (number, name))
    pages = [p % show.title if "%d" in p else p for p in PAGES]
    page = browser.page(browser.context(), 390, 844)
    show.enter(page, show.url + "/operator?lang=en", "operator")
    pairs = names = starts = 0
    faults = []

    print("right to left", flush=True)
    for width in (1280, 390, 320):
        page.resize(width, 844, width < 1000)
        for path in pages:
            for lang in ("en", "ar"):
                page.open(show.url + join(path, lang))
                at = "%s in %s at %d px" % (path, lang, width)
                root = page.run("[document.documentElement.lang,document.documentElement.dir]")
                if root != [lang, "rtl" if lang == "ar" else "ltr"]:
                    faults.append("%s: the page says %s" % (at, root))
                for what, code in (("order", ORDER), ("starts", STARTS)):
                    got = page.run(code)
                    if got["bad"]:
                        faults.append("%s: wrong %s, %d of %d: %s" % (at, what, len(got["bad"]), len(got["bad"]) + got["good"], got["bad"][:3]))
                    if what == "order":
                        pairs += got["good"]
                    else:
                        starts += got["good"]
                spill = page.run(SPILL)
                if spill:
                    faults.append("%s: leaves the screen: %s" % (at, spill))
                got = page.run(BIDI % json.dumps(list(NAMES.values())))
                if got["bad"]:
                    faults.append("%s: names: %s" % (at, got["bad"][:3]))
                names += got["seen"]
                if lang == "ar":
                    left = page.run(LEFT % json.dumps(KEPT))
                    if left:
                        faults.append("%s: still English: %s" % (at, left))
    if faults:
        raise Failed("%d faults:\n    %s" % (len(faults), "\n    ".join(faults[:40])))
    check("every row runs from the reader's side in both directions", pairs > 500, "%d pairs of boxes" % pairs)
    check("every text starts on the reader's side", starts > 200, "%d texts" % starts)
    check("names of both directions are whole, isolated and never mixed with their line", names > 20, "%d names" % names)
    check("nothing leaves the screen at 1280, 390 and 320 px", True, "%d pages in English and Arabic" % len(pages))

    print("the mixer and the light, side by side", flush=True)
    page.resize(1280, 844, False)
    # One fader row: its label, its field and its button, from the reader's side.
    row = "(()=>{const f=document.querySelector('main input:not([type=hidden])'),b=f.closest('form').querySelector('button');const a=f.getBoundingClientRect(),c=b.getBoundingClientRect();return [a.left,c.left,Math.abs(a.top-c.top)]})()"
    sides = {}
    for lang in ("en", "ar"):
        page.open(show.url + "/mixer?live=0&lang=" + lang)
        sides[lang] = page.run(row)
    check("the fader's field and button change places", sides["en"][0] < sides["en"][1] and sides["ar"][0] > sides["ar"][1], json.dumps(sides))
    page.open(show.url + "/tally/2?lang=ar")
    show.ask("cut 2")
    wait("the light says it in Arabic", 6, lambda: page.safe("document.getElementById('lights')&&document.getElementById('lights').textContent.includes('على الهواء')"))
    check("the running light speaks Arabic", True)

    print("long words", flush=True)
    for width in (320, 390):
        page.resize(width, 844)
        for path in pages:
            page.open(show.url + join(path, "de"))
            spill = page.run(SPILL)
            if spill:
                faults.append("%s in long words at %d px: %s" % (path, width, spill))
    if faults:
        raise Failed("%d faults:\n    %s" % (len(faults), "\n    ".join(faults[:40])))
    grown = page.run("document.body.innerText.length")
    check("nothing leaves a 320 px screen with long words", grown > 0, "%d pages" % len(pages))

    print("the browser's own language", flush=True)
    for wish, lang, way in (("ar-EG,ar;q=0.9,en;q=0.5", "ar", "rtl"), ("es-MX,es;q=0.9", "es-MX", "ltr"), ("de,en;q=0.5", "de", "ltr"), ("fr,en;q=0.5", "en", "ltr")):
        other = browser.page(browser.context(), 390, 844)
        other.call("Emulation.setUserAgentOverride", {"userAgent": "Mozilla/5.0 FreeMix test", "acceptLanguage": wish})
        other.open(show.url + "/operator")
        got = other.run("[document.documentElement.lang,document.documentElement.dir]")
        check("a browser that asks for %s" % wish, got in ([lang, way], [lang.split("-")[0], way]), got)
        other.open(show.url + "/operator?lang=en")
        if other.run("document.documentElement.lang") != "en":
            raise Failed("the address does not win over %s" % wish)
        other.clean(wish.split(",")[0])
        other.close()
    page.clean("all pages")
    return "%d pages in English, Arabic and long words" % len(pages)


story(run)
