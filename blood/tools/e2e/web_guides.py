"""Project guides in the operator dashboard and the live control room."""
from web_cdp import UNJUDGED, Failed, check, wait


def project_guides(page, server, room=False):
    before = server.ask("state")
    check("the project guides start hidden", page.run("!document.getElementById('project-guides').checked"))
    page.press("#project-guides")
    # Resolve the actual CSS layer. The room uses one repeating image over
    # the top pair. The dashboard uses one over each fitted monitor.
    visible = """(async()=>{
      const room=!!document.getElementById('sheet');
      const frames=[...document.querySelectorAll(room?'#sheet':'.monitor-frame')];
      if(frames.length!==(room?1:2))return false;
      for(const frame of frames){
        const style=getComputedStyle(frame,room?'::before':'::after');
        const match=style.backgroundImage.match(/^url\\(["']?([^"')]+)["']?\\)$/);
        if(!match||style.pointerEvents!=='none')return false;
        const image=new Image();image.src=match[1];await image.decode();
        const c=document.createElement('canvas');c.width=image.naturalWidth;c.height=image.naturalHeight;
        if(c.width!==320||c.height!==180)return false;
        const ctx=c.getContext('2d',{willReadFrequently:true});ctx.drawImage(image,0,0);
        const rgba=x=>[...ctx.getImageData(x,90,1,1).data].join(',');
        if(rgba(16)!=='255,255,0,255'||rgba(15)!=='0,0,0,0'||rgba(160)!=='0,0,0,0')return false;
        if(room){
          const h=frame.getBoundingClientRect().width*180/640;
          if(!(Math.abs(parseFloat(style.height)-h)<1)||style.backgroundRepeat!=='repeat-x')return false;
        }else if(style.backgroundSize!=='contain'||frame.querySelector('img').naturalWidth!==320)return false;
      }
      return true;
    })()"""
    check("the two monitors carry the demo project's transparent title-safe outline", page.run(visible))
    page.press("#project-guides")
    pseudo = "getComputedStyle(document.querySelector('#sheet'),'::before')" if room else "getComputedStyle(document.querySelector('.monitor-frame'),'::after')"
    check("the operator can hide the layer", page.run(pseudo + ".backgroundImage==='none'"))
    now = server.ask("state")
    check("guides leave both buses and the show revision untouched", all(now[k] == before[k] for k in ("program", "preview", "revision")))


def starved(show):
    """The ticks that the daemon itself counts as left out and as late."""
    rows = {r["metric"]: r.get("value") or 0 for r in show.agent("stats.get", {})["rows"]}
    return rows["show.skipped"], rows["show.late"]


def follows(name, page, show, before, layer, want):
    """Waits for the layer. The page hides it beside a picture older than 1.5 s. If it did so in every look
    and the daemon counts starvation since `before`, nothing was learnt; otherwise it is a failure."""
    fresh = []

    def look():
        if page.run("document.getElementById('room').dataset.picture==='new'"):
            fresh.append(True)
        return page.run(layer) == want

    try:
        return wait(name, 5, look)[1]
    except Failed as why:
        skipped, late = (b - a for a, b in zip(before, starved(show)))
        if fresh or not str(why).startswith(name) or skipped + late <= 0:
            raise
        UNJUDGED.append("%s: the picture was too old in all of 5 s, and the show left out %d ticks and was late for %d" % (name, skipped, late))
        return 5.0


def edited_guides(page, show):
    """Somebody else edits the guides while /room is open. Its layer follows without a reload, there and back."""
    edges = """(async()=>{
      const at=getComputedStyle(document.getElementById('sheet'),'::before').backgroundImage.match(/^url\\(["']?([^"')]+)["']?\\)$/);
      if(!at)return '';
      const image=new Image();image.src=at[1];
      try{await image.decode();}catch(e){return '';}
      const c=document.createElement('canvas');c.width=image.naturalWidth;c.height=image.naturalHeight;
      const ctx=c.getContext('2d',{willReadFrequently:true});ctx.drawImage(image,0,0);
      return [16,80].filter(x=>[...ctx.getImageData(x,90,1,1).data].join(',')==='255,255,0,255').join(' ');
    })()"""
    before = starved(show)
    page.press("#project-guides")
    page.run("window.sameDocument=1")
    follows("the room shows the title-safe outline", page, show, before, edges, "16")
    show.agent("outputs.setGuides", {"guides": ["box:25,0,50,100"]}, "edit")
    took = follows("the open room shows the edited guides alone", page, show, before, edges, "80")
    show.agent("history.undo", {"edit": str(show.agent("show.get", {})["nextUndo"])}, "history")
    follows("the open room shows the first guides again after undo", page, show, before, edges, "16")
    check("the page is still the same document", page.run("window.sameDocument===1"))
    if not UNJUDGED:
        check("the open room followed the edit and its undo", True, "%.2f s" % took)
    page.press("#project-guides")
