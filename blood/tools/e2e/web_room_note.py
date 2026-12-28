"""What the control room says about a press. "Waiting for the project disk" is no outcome: the page asks on until the press landed or was refused.

The daemon ends the wait after 10 s and the page after 12 s; two requests without an answer take 2.5 s each. So every press has an outcome
within PATIENCE.
"""
from web_cdp import wait

PATIENCE = 18
# A press that does not wait for the disk has its answer before the page would send it a second time.
PROMPT = 2.5
SAID = "(t=>t.startsWith('Waiting for the project disk:')?'':t)(document.getElementById('say').textContent)"
# The page marks the control whose press waits.
IDLE = "!document.querySelector('#room [aria-busy]')"
ARM = """(()=>{delete document.getElementById('room').dataset.receipt;window.fmWaited=false;
  if(!window.fmEye){window.fmEye=new MutationObserver(all=>{if(all.some(m=>m.target.hasAttribute('aria-busy')))window.fmWaited=true});
    window.fmEye.observe(document,{subtree:true,attributes:true,attributeFilter:['aria-busy']})}
  return 1})()"""


def said(page):
    """The page's words, or nothing while a press only waits."""
    return page.run(SAID)


def idle(page):
    """While one press waits, the page sends no other."""
    wait("no press waits for the disk", PATIENCE, lambda: page.safe(IDLE))


def arm(page):
    """Before a press: forgets the last receipt, and notes from now on whether the page had to wait."""
    page.run(ARM)


def fader(page, key):
    """What the page knows of a fader that did not get its way."""
    return page.run("""(()=>{const f=document.querySelector("[data-fader='%s']");
        return 'the page says "'+document.getElementById('say').textContent+'", its link is '+document.getElementById('room').dataset.link+', the fader stands at '+(f&&f.value)})()""" % key)


def waited(page):
    return page.run("window.fmWaited")
