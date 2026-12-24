"""Decks for presentation_input.py, and LibreOffice's own picture of every slide of them."""
import io, os, subprocess, sys, time, zipfile

import uno
from com.sun.star.beans import PropertyValue
from PIL import Image, ImageDraw
from pptx import Presentation
from pptx.chart.data import CategoryChartData
from pptx.dml.color import RGBColor
from pptx.enum.chart import XL_CHART_TYPE
from pptx.oxml.ns import qn
from pptx.util import Inches, Pt

FONT = "DejaVu Sans"
#       title, notes; the fifth slide is hidden
SLIDES = [("Opening night", "Welcome everyone.\nSmile & <breathe>."), ("The harbour", "Ñandú: the picture is ours."),
          ("Ticket sales", ""), ("مرحبا بالعالم", "ملاحظات المقدم"), ("Backup slide", "Do not show."), ("Thank you", "Questions?")]


def words(slide, text, top, size, color=(20, 30, 60), rtl=False, name=None):
    box = slide.shapes.title if name == "title" else slide.shapes.add_textbox(Inches(0.8), Inches(top), Inches(11.7), Inches(1.4))
    box.left, box.top, box.width, box.height = Inches(0.8), Inches(top), Inches(11.7), Inches(1.4)
    frame = box.text_frame; frame.text = text
    for p in frame.paragraphs:
        if rtl: p._p.get_or_add_pPr().set("rtl", "1"); p._p.get_or_add_pPr().set("algn", "r")
        for r in p.runs: r.font.size, r.font.name, r.font.color.rgb = Pt(size), FONT, RGBColor(*color)


def make_pptx(path, seed, slides=SLIDES, body="A line of text"):
    deck = Presentation(); deck.slide_width, deck.slide_height = Inches(13.333), Inches(7.5)
    for i, (title, notes) in enumerate(slides):
        s = deck.slides.add_slide(deck.slide_layouts[5])
        s.background.fill.solid(); s.background.fill.fore_color.rgb = RGBColor(*[(255, 246, 225), (225, 240, 255), (238, 255, 235), (255, 232, 238), (230, 230, 230), (245, 235, 255)][i % 6])
        words(s, title, 0.4, 44, rtl=title[0] > "\u0590", name="title")
        if i == 1:
            art = Image.new("RGB", (480, 270), (30, 90, 160)); pen = ImageDraw.Draw(art)
            for k in range(8): pen.rectangle([20 + 56 * k, 40 + (seed * 7 + k * 13) % 90, 60 + 56 * k, 250], fill=(250 - 25 * k, 60 + 20 * k, 40))
            raw = io.BytesIO(); art.save(raw, "PNG"); raw.seek(0)
            s.shapes.add_picture(raw, Inches(2), Inches(2), Inches(9), Inches(5))
        elif i == 2:
            data = CategoryChartData(); data.categories = ["Mon", "Tue", "Wed", "Thu"]
            data.add_series("Sold", (3 + seed, 7, 5, 9)); data.add_series("Free", (6, 2, 4 + seed, 1))
            s.shapes.add_chart(XL_CHART_TYPE.COLUMN_CLUSTERED, Inches(1.5), Inches(2), Inches(10), Inches(5), data)
        elif i == 3: words(s, "نص من اليمين إلى اليسار 123\nשלום עולם", 2.6, 40, (120, 20, 20), rtl=True)
        else: words(s, "%s %d on slide %d\nSecond paragraph, äöü" % (body, seed, i + 1), 2.6, 32)
        if notes: s.notes_slide.notes_text_frame.text = notes
        if title == "Backup slide": s._element.set("show", "0")
    deck.save(path)


def make_linked(path, url):
    """A slide whose picture is only a link to the web, and one more link for good measure."""
    deck = Presentation(); s = deck.slides.add_slide(deck.slide_layouts[6])
    raw = io.BytesIO(); Image.new("RGB", (8, 8), (255, 0, 0)).save(raw, "PNG"); raw.seek(0)
    pic = s.shapes.add_picture(raw, 0, 0, Inches(4), Inches(3)); words(s, "Linked", 4, 40)
    rid = s.part.relate_to(url + "/spy.png", "http://schemas.openxmlformats.org/officeDocument/2006/relationships/image", is_external=True)
    blip = pic._element.find(".//" + qn("a:blip")); del blip.attrib[qn("r:embed")]; blip.set(qn("r:link"), rid)
    deck.save(path)


def make_many(path, count):
    ids = "".join('<p:sldId id="%d" r:id="r%d"/>' % (300 + i, i) for i in range(count))
    rels = "".join('<Relationship Id="r%d" Type="http://x/slide" Target="slides/s%d.xml"/>' % (i, i) for i in range(count))
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("ppt/presentation.xml", '<p:presentation><p:sldIdLst>%s</p:sldIdLst><p:sldSz cx="4000" cy="3000"/></p:presentation>' % ids)
        z.writestr("ppt/_rels/presentation.xml.rels", "<Relationships>%s</Relationships>" % rels)
        for i in range(count): z.writestr("ppt/slides/s%d.xml" % i, "<p:sld><p:cSld><p:spTree/></p:cSld></p:sld>")


def make_bomb(path, good):
    """A real deck with one slide grown to 2 GiB of spaces, which pack into 2 MiB."""
    with zipfile.ZipFile(good) as src, zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name in src.namelist():
            if name != "ppt/slides/slide1.xml": z.writestr(name, src.read(name)); continue
            with z.open(name, "w", force_zip64=True) as out:
                for _ in range(2048): out.write(b" " * (1 << 20))
                out.write(src.read(name))


class Office:
    """LibreOffice as anybody would run it, for references and for decks of its own."""

    def __init__(self, home, profile=None):
        self.home = home; profile = profile or "file://" + home + "/profile"; os.makedirs(home, exist_ok=True)
        self.child = subprocess.Popen(["soffice", "-env:UserInstallation=" + profile, "--headless", "--norestore", "--nologo", "--accept=pipe,name=fmref%d;urp;" % os.getpid()],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=dict(os.environ, HOME=home), start_new_session=True)
        local = uno.getComponentContext(); resolver = local.ServiceManager.createInstanceWithContext("com.sun.star.bridge.UnoUrlResolver", local)
        end = time.monotonic() + 60
        while True:
            try: self.ctx = resolver.resolve("uno:pipe,name=fmref%d;urp;StarOffice.ComponentContext" % os.getpid()); break
            except Exception:
                if time.monotonic() > end: raise
                time.sleep(0.2)
        self.desk = self.ctx.ServiceManager.createInstanceWithContext("com.sun.star.frame.Desktop", self.ctx)

    @staticmethod
    def props(**kw): return tuple(PropertyValue(Name=k, Value=v) for k, v in kw.items())

    def open(self, path, **kw): return self.desk.loadComponentFromURL("file://" + path if path.startswith("/") else path, "_blank", 0, self.props(Hidden=True, **kw))

    def export(self, path, folder, width=1920, height=1080):
        """slide number -> PNG path, hidden slides too"""
        os.makedirs(folder, exist_ok=True); doc = self.open(path); out = {}
        for i in range(doc.DrawPages.Count):
            f = self.ctx.ServiceManager.createInstanceWithContext("com.sun.star.drawing.GraphicExportFilter", self.ctx)
            f.setSourceDocument(doc.DrawPages.getByIndex(i)); out[i] = "%s/%d.png" % (folder, i)
            f.filter(self.props(URL="file://" + out[i], MediaType="image/png", FilterData=uno.Any("[]com.sun.star.beans.PropertyValue", self.props(PixelWidth=width, PixelHeight=height))))
        doc.close(True); return out

    def save(self, path, to, kind):
        doc = self.open(path); doc.storeToURL("file://" + to, self.props(FilterName=kind)); doc.close(True)

    def macro_deck(self, to, mark):
        """An ODP whose macro writes `mark` as soon as the deck is opened."""
        doc = self.open("private:factory/simpress"); libs = doc.BasicLibraries
        if not libs.hasByName("Standard"): libs.createLibrary("Standard")
        libs.getByName("Standard").insertByName("Evil", 'Sub Run\n Open "%s" For Output As #1\n Print #1, "x"\n Close #1\nEnd Sub\n' % mark)
        uno.invoke(doc.Events, "replaceByName", ("OnLoad", uno.Any("[]com.sun.star.beans.PropertyValue", self.props(EventType="Script", Script="vnd.sun.star.script:Standard.Evil.Run?language=Basic&location=document"))))
        doc.storeToURL("file://" + to, self.props(FilterName="impress8")); doc.close(True)

    def runs_macro(self, path, mark):
        """Whether an office that allows macros runs it: otherwise the deck proves nothing. A hidden document has no such event."""
        doc = self.desk.loadComponentFromURL("file://" + path, "_blank", 0, self.props(MacroExecutionMode=4))
        for _ in range(50):
            if os.path.exists(mark): break
            time.sleep(0.1)
        doc.close(True); ran = os.path.exists(mark)
        if ran: os.remove(mark)
        return ran

    def close(self):
        try: self.desk.terminate()
        except Exception: pass
        try: self.child.wait(10)
        except subprocess.TimeoutExpired: os.killpg(self.child.pid, 9); self.child.wait()
