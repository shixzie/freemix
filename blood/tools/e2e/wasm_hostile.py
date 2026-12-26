"""Hostile modules on the real freemixd. Run by wasm_hostile.sh.

Each module stays within what a script may have, 256 KiB, and uses it for one kind of work: blocks with many
operands, br_table, long names, segments and locals for the checker, and bulk operations, calls and a full
memory with a deep stack for the runtime."""
import hashlib, os, secrets, sys, threading, time
from web_cdp import WORK
from frame_judge import Frames as Judge
from wasm_daemon import Show, expect, judge, pace, passed

MARK = "VET" + secrets.token_hex(6)
MAX = 256 * 1024
I32 = b"\x7f"
def leb(v):
    r=b''
    while True:
        b=v&0x7f; v>>=7
        if v: r+=bytes([b|0x80])
        else: return r+bytes([b])
def sleb(v):
    r=b''
    while True:
        b=v&0x7f; v>>=7
        if (v==0 and not b&0x40) or (v==-1 and b&0x40): return r+bytes([b])
        r+=bytes([b|0x80])
def vec(items): return leb(len(items))+b''.join(items)
def sec(i,b): return bytes([i])+leb(len(b))+b
def ty(p,r): return b'\x60'+leb(p)+I32*p+leb(r)+I32*r
def name(s): return leb(len(s))+s.encode()
def body(code,locals_=b'\x00'):
    b=locals_+code+b'\x0b'; return leb(len(b))+b
def c(n): return b'\x41'+sleb(n)
def module(types,funcs,bodies,run,mem=None,table=None,imports=(),extra_exports=(),elems=(),datas=()):
    m=b'\0asm\1\0\0\0'+sec(1,vec(types))
    if imports: m+=sec(2,vec(list(imports)))
    m+=sec(3,vec([leb(f) for f in funcs]))
    if table is not None: m+=sec(4,b'\x01\x70\x00'+leb(table))
    if mem is not None: m+=sec(5,b'\x01\x00'+leb(mem))
    m+=sec(7,vec([name('run')+b'\0'+leb(run)]+list(extra_exports)))
    if elems: m+=sec(9,vec(list(elems)))
    m+=sec(10,vec(bodies))
    if datas: m+=sec(11,vec(list(datas)))
    return m
MADE = {}
def put(n, m):
    assert len(m) <= MAX, (n, len(m))
    MADE[n] = m
V=ty(0,0); BIG=ty(256,256); fill=b''.join(b'\x20'+leb(i) for i in range(256))
room=MAX-3000
def one(big,run=b''): return module([V,BIG],[0,1],[body(run),body(big)],0)
put('c_blocks',   one(fill+b'\x02\x01\x0b'*(room//3)))
put('c_loops',    one(fill+b'\x03\x01\x0b'*(room//3)))
put('c_dead_blocks', one(b'\x00'+b'\x02\x01\x0b'*(room//3)))
put('c_br_if',    one(fill+b'\x02\x01'+b'\x20\x00\x0d\x00'*(room//4)+b'\x0b'))
put('c_dead_br_if', one(b'\x00'+b'\x0d\x00'*(room//2)))
n=room-1000
put('c_br_table', one(fill+b'\x02\x01\x02\x01'+c(0)+b'\x0e'+leb(n)+b'\x00\x01'*(n//2)+(b'\x00' if n%2 else b'')+b'\x00'+b'\x0b\x0b'))
put('c_br_tables', one(fill+b'\x02\x01'*64+(c(0)+b'\x0e'+leb(63)+bytes(range(64))+b'\x0b\x02\x01')*(3000)+b'\x0b'*64))
put('c_calls',    one(fill+b'\x10\x01'*(room//2)))
put('c_returns',  one((b'\x02\x01'+b'\x0f'+b'\x0b')*0+fill+b'\x0f'*(room)))
put('c_locals',   module([V],[0]*8192,[body(b'',b'\x01'+leb(4096)+I32)]*8192,0))
put('c_functions',module([V],[0]*8192,[body(b'\x01'*20)]*8192,0))
put('c_nesting',  one(b''.join([b'\x02\x40'*1000+b'\x0b'*1000]*80)+fill))
put('c_nest_br',  one(b'\x02\x40'*1000+b'\x20\x00\x0d'.join([b'']+[leb(i%1000) for i in range(50000)])+b'\x0b'*1000+fill))
put('c_types',    module([V]+[b'\x60'+leb(250)+I32*(249)+(b'\x7f' if i%2 else b'\x7e')+leb(250)+I32*250 for i in range(500)],[0],[body(b'')],0))
put('c_imports',  module([V,ty(2,0)],[0],[body(b'')],1024,imports=[name('freemix_v1')+name('log')+b'\0\1']*1024))
put('c_longnames',module([V],[0],[body(b'')],0,extra_exports=[name('a'*58+'%04d'%i)+b'\0\0' for i in range(3900)]))
put('c_elements', module([V],[0],[body(b'')],0,table=16384,elems=[b'\0\x41\0\x0b'+leb(60)+b'\0'*60]*3900))
put('c_data',     module([V],[0],[body(b'')],0,mem=16,datas=[b'\0\x41\0\x0b'+leb(56)+b'x'*56]*4000))
put('c_operands', one(b'\x20\x00'*4000+(b'\x20\x00\x21\x01')*60000+b'\x1a'*4000+fill))
def loop(x): return b'\x03\x40'+x+b'\x0c\x00\x0b'
def run(n,x,**k):
    put('r_'+n, module([V]+k.pop('types',[]),[0]+k.pop('funcs',[]),[body(loop(x),k.pop('loc',b'\0'))]+k.pop('bodies',[]),0,**k))
run('plain', b'\x20\x00\x41\x01\x6a\x21\x00',loc=b'\x01\x01'+I32)
run('fill_all', c(0)+c(1)+c(1<<20)+b'\xfc\x0b\x00',mem=16)
run('fill_63', c(0)+c(1)+c(63)+b'\xfc\x0b\x00',mem=16)
run('fill_page', c(0)+c(1)+c(65536)+b'\xfc\x0b\x00',mem=16)
for k in (7,15,255): run('fill_%d'%k, c(0)+c(1)+c(k)+b'\xfc\x0b\x00',mem=16)
run('copy_all', c(1)+c(0)+c((1<<20)-1)+b'\xfc\x0a\x00\x00',mem=16)
run('copy_63', c(1)+c(0)+c(63)+b'\xfc\x0a\x00\x00',mem=16)
run('table_copy', c(1)+c(0)+c(16383)+b'\xfc\x0e\x00\x00',table=16384)
run('table_copy_15', c(1)+c(0)+c(15)+b'\xfc\x0e\x00\x00',table=16384)
run('elem_drop', b'\xfc\x0d\x00',table=1,elems=[b'\0\x41\0\x0b\x01\x00'])
run('locals', b'\x10\x01',funcs=[0],bodies=[body(b'',b'\x01'+leb(4096)+I32)])
run('locals_7', b'\x10\x01',funcs=[0],bodies=[body(b'',b'\x01'+leb(7)+I32)])
run('call', b'\x10\x01',funcs=[0],bodies=[body(b'')])
run('indirect', c(0)+b'\x11\x00\x00',funcs=[0],bodies=[body(b'')],table=1,elems=[b'\0\x41\0\x0b\x01\x01'])
F=b'\x44'+b'\x11'*7+b'\x40'
run('f64_sqrt', F+b'\x9f\x1a')
run('f64_nearest', F+b'\x9e\x1a')
run('f64_div', b'\x20\x00'+F+b'\xa3\x21\x00',loc=b'\x01\x01\x7c')
run('i64_div', b'\x20\x00\x42\x07\x7f\x21\x00',loc=b'\x01\x01\x7e')
run('grow_0', c(0)+b'\x40\x00\x1a',mem=16)
run('grow_fail', c(1)+b'\x40\x00\x1a',mem=16)
# Full memory and as deep a stack as it gets, then an endless loop at the bottom.
deep=b'\x23\x00\x45\x04\x40'+loop(b'\x01')+b'\x0b\x23\x00\x41\x01\x6b\x24\x00\x10\x01'
def withglobal(m,n):  # the global section goes between memory and exports
    i=8
    while True:
        id_=m[i]; j=i+1; s=0; sh=0
        while True:
            b=m[j]; s|=(b&127)<<sh; sh+=7; j+=1
            if b<128: break
        if id_==7: return m[:i]+sec(6,b'\x01\x7f\x01'+c(n)+b'\x0b')+m[i:]
        i=j+s
put('r_fat',withglobal(module([V],[0,0],[body(b'\x10\x01'),body(deep,b'\x01'+leb(60)+I32)],0,mem=16),1000))

put("k_trap", module([V], [0], [body(b"")], 0) + sec(0, name("mark") + (MARK + "-trap").encode()))
put("k_slow", module([V], [0], [body(b"")], 0) + sec(0, name("mark") + (MARK + "-slow").encode()))


class Frames(threading.Thread):
    """The longest time in which the show's frame number stood still."""
    def __init__(self, show):
        super().__init__(daemon=True)
        self.show, self.link, self.over, self.worst = show, show.connect(), False, 0.0
        self.start()

    def run(self):
        import json
        last, since = None, time.monotonic()
        while not self.over:
            self.link.request("GET", "/api/status", None, {"Authorization": "Bearer " + self.show.keys["viewer"]})
            frame = json.loads(self.link.getresponse().read())["frame"]
            now = time.monotonic()
            if frame != last: last, since = frame, now
            self.worst = max(self.worst, now - since)
            time.sleep(0.005)

    def end(self):
        self.over = True
        self.join(10)
        return self.worst


def path(name):
    out = os.path.join(WORK, name + ".wasm")
    with open(out, "wb") as f: f.write(MADE[name])
    return out


def main():
    Show.more_env = {"FREEMIX_VET_SELFTEST": MARK}
    show = Show("hostile")
    script = 1

    # The slowest to check.
    frames, slowest, words = Frames(show), ("", 0.0), {}
    for name in sorted(n for n in MADE if n.startswith("c_")):
        began = time.monotonic()
        done = show.script_once("script", "create", "--wasm", path(name), "1", name, "--as-admin", fails=None)
        took = time.monotonic() - began
        if took > slowest[1]: slowest = (name, took)
        words[name] = "taken" if done is True else done
        if done is True: show.script("script", "remove", "1")
    worst = frames.end()
    for name, said in words.items(): print("  %-16s %s" % (name, said), flush=True)
    expect(slowest[1] < 3, "%s took %.1f s" % slowest)
    expect(worst < 0.25, "a frame stood for %.0f ms" % (worst * 1000))
    passed("%d modules made to be slow to check: the slowest took %.2f s from the command line (%s), and no frame stood for longer than %.0f ms" % (len(words), slowest[1], slowest[0], worst * 1000))

    # The slowest to run, eight at a time.
    time.sleep(256 / 30 + 1)
    clock, unjudged = Judge(show), set()
    for kinds in (["r_fat"] * 8, ["r_fill_all", "r_fill_63", "r_copy_all", "r_table_copy", "r_locals", "r_indirect", "r_grow_fail", "r_f64_sqrt"]):
        for n, name in enumerate(kinds): show.script("script", "create", "--wasm", path(name), str(n + 1), name, "--as-admin")
        clock.begin(pace(show, 3))
        busy, end = {}, time.monotonic() + 8
        while time.monotonic() < end:
            for row in show.asked("scripts")["rows"]:
                if row["run"] == "Idle" or "Faulted" in row["run"]: show.script("script", "run", str(row["script"]), "--as-admin")
            for k, v in pace(show, 0.2).items(): busy[k] = max(busy.get(k, 0), v)
        state, said = clock.verdict("eight of " + ", ".join(sorted(set(kinds))), busy)
        expect(state != "fail", said)
        if state == "none": unjudged.add(said)
        else: passed("their frames: " + said)
        for n, name in enumerate(kinds):
            ends = [t for k, t in show.log_of(n + 1) if k == "failed"]
            expect(all("without a wait" in t or "call stack" in t for t in ends) and ends, "%s ended with %s" % (name, ends[:2]))
        show.script("script", "stop", "all")
        for n in range(len(kinds)): show.script("script", "remove", str(n + 1))
    passed("eight modules at once that fill memory, copy tables, call and clone their state as much as they can: each ends by its budget")
    clock.end()

    # The checker dies, or never ends.
    before, frames = show.status()["revision"], Frames(show)
    for name in ("k_trap", "k_slow"):
        began = time.monotonic()
        said = show.script("script", "create", "--wasm", path(name), "1", name, "--as-admin", fails=True)
        print("  %s after %.1f s: %s" % (name, time.monotonic() - began, said.strip()[:200]), flush=True)
        if name == "k_slow": time.sleep(max(0, began + 12 - time.monotonic()))      # the command line gives up first
    worst = frames.end()
    left = [f for _, _, names in os.walk(show.bundle + "/assets") for f in names]
    expect(not any(hashlib.sha256(MADE[n]).hexdigest() in left for n in ("k_trap", "k_slow")), "a module that nobody could check was stored")
    expect(show.child.poll() is None and show.status()["revision"] == before and show.asked("scripts")["rows"] == [], "the show changed")
    expect(worst < 0.25, "a frame stood for %.0f ms" % (worst * 1000))
    show.switch("cut")
    show.until("the show cuts", lambda: show.status()["revision"] > before)
    show.stop()
    passed("a module that kills its checker and one that keeps it busy for ever are not taken; the show runs on, with no frame longer than %.0f ms" % (worst * 1000))
    if unjudged:
        print("NO VERDICT on the frames, all else passed: " + "; ".join(sorted(unjudged)), flush=True)
        sys.exit(75)


judge(main)
