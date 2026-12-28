"""Project guides in the operator dashboard and the live control room."""
from web_cdp import check, wait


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
    page.press("#project-guides")
    page.run("window.sameDocument=1")
    wait("the room shows the title-safe outline", 5, lambda: page.run(edges) == "16")
    show.agent("outputs.setGuides", {"guides": ["box:25,0,50,100"]}, "edit")
    _, took = wait("the open room shows the edited guides alone", 5, lambda: page.run(edges) == "80")
    show.agent("history.undo", {"edit": str(show.agent("show.get", {})["nextUndo"])}, "history")
    wait("the open room shows the first guides again after undo", 5, lambda: page.run(edges) == "16")
    check("the open room followed both edits in the same document", page.run("window.sameDocument===1"), "%.2f s" % took)
    page.press("#project-guides")
