"""The T-bar of Program in the control room, judged by the recording: half and back shows nothing but Program again, and the full way is one take."""
import itertools, os, time

os.environ.setdefault("FM_ROOM_SECONDS", "60")
import web_room_show as show_script
from soak_media import FPS, codes
from web_cdp import WORK, Failed, check, story, wait

# Shorter clips than the three-minute show's, so not in its folder.
show_script.CLIPS = os.path.join(os.path.dirname(WORK), "room-bar-clips")
OLD, NEW = 10, 11
ROW = "document.querySelector('[data-bar-row=\"1\"]')"


def held(room):
    bars = room.state()["view"]["bars"]
    return bars[0] if bars else None


def drag(room, to):
    """Drags the slider over one second as the browser reports a drag, and lets it rest."""
    room.page.run("""(async()=>{const f=document.querySelector('[data-bar]'),from=Number(f.value);
        for(let i=1;i<=30;i++){f.value=from+(%d-from)*i/30;f.dispatchEvent(new Event('input',{bubbles:true}));await new Promise(r=>setTimeout(r,33));}
        f.dispatchEvent(new Event('change',{bubbles:true}));})()""" % to)
    wait("the show has the T-bar at %d" % to, 5, lambda: (held(room) or {}).get("at") == to, step=0.05)


def judge(show):
    files = [f for f in os.listdir(show.record) if f.endswith(".mp4")]
    check("there is one recording", len(files) == 1, files)
    seen = codes(os.path.join(show.record, files[0]))
    runs = [(source, len(list(part))) for source, part in itertools.groupby(c and c[0] for c in seen)]
    print("  info sources and pictures: %s" % runs)
    # One damaged picture in the middle of a source is not a change.
    long = []
    for source, count in runs:
        if count < 3 and source is None:
            continue
        if long and long[-1][0] == source:
            long[-1][1] += count
        else:
            long.append([source, count])
    check("half and back brings nothing but Program, and the full way is one take", [s for s, _ in long] == [OLD, None, OLD, None, NEW], long)
    check("half of the way, both pictures stand on air", long[1][1] >= FPS, "%d pictures" % long[1][1])
    check("back at the start and after the cancel it is Program for the whole time", long[2][1] >= 2 * FPS, "%d pictures" % long[2][1])
    return long


def run(browser, ends):
    show = show_script.Show()
    ends.append(show.stop)
    browser.pages_as = "window"
    boss = show_script.Room(show, browser, "operator", 1366, 900)
    second = show_script.Room(show, browser, "graphics", 390, 844, True)
    wait("the clips play", 30, lambda: boss.page.safe("Number(document.getElementById('picture').dataset.count||0)>10"), step=0.1)
    view = boss.state()["view"]
    check("the show rests on two cameras", (view["program"], view["preview"], view["bars"]) == (OLD, NEW, []), view["bars"])
    boss.press("[data-op=record][data-slot='1']")
    wait("the page says that it records", 15, lambda: "Recording 0:" in boss.page.run("document.querySelector('[data-out=record-1] .now').textContent"))
    time.sleep(1.5)

    print("half, back and cancel")
    boss.choose("kind", "wipe")
    boss.press("[data-op=bar-start]")
    wait("the slider is there", 5, lambda: boss.page.run("(f=>!f.hidden&&document.activeElement===f)(document.querySelector('[data-bar]'))"))
    drag(boss, 5000)
    time.sleep(1.5)
    said = boss.page.run(ROW + ".querySelector('.now').textContent")
    check("the page says what is held, how far and by whom", "50%" in said and "Held by: a web page" in said, said)
    wait("nobody may cut meanwhile", 5, lambda: boss.page.run("!!document.querySelector('[data-op=cut]').dataset.off"))
    theirs, _ = wait("the second page shows it", 5, lambda: (lambda t: t if "50%" in t else None)(second.page.run(ROW + ".querySelector('.now').textContent")))
    second.page.press("[data-op=bar-commit][data-slot='1']")
    why, _ = wait("the refusal", 5, lambda: second.page.run("document.getElementById('say').textContent"))
    check("who may not switch sees it, may not end it and reads why", "role" in why and held(boss) is not None, theirs)
    put = """(f=>{f.value=%d;f.dispatchEvent(new Event('input',{bubbles:true}))})(document.querySelector('[data-bar]'))"""
    boss.page.run(put % 5500)
    wait("the hand is on the slider", 5, lambda: held(boss)["at"] == 5500, step=0.05)
    show.agent("mixes.tbarMove", {"mix": 1, "position": 4000}, "switch")
    boss.page.run(put % 9000)
    wait("the slider lets go", 5, lambda: "let go" in boss.page.run("document.getElementById('say').textContent"))
    boss.page.run(put % 9500)
    time.sleep(0.5)
    check("of two hands the page lets go, and stays so until the hand leaves the slider", held(boss)["at"] == 4000)
    wait("the slider shows the show's place", 5, lambda: boss.page.run("document.querySelector('[data-bar]').value") == "4000")
    boss.page.run("document.querySelector('[data-bar]').dispatchEvent(new Event('change',{bubbles:true}))")
    drag(boss, 0)
    time.sleep(1)
    now = boss.state()["view"]
    check("back at the start it is still held, and Program is the same", now["program"] == OLD and now["bars"][0]["at"] == 0)
    boss.press("[data-op=bar-cancel][data-slot='1']")
    now = boss.state()["view"]
    check("the cancel leaves Program and Preview as they were", (now["program"], now["preview"], now["bars"]) == (OLD, NEW, []))
    time.sleep(1.5)

    print("the full way")
    boss.press("[data-op=bar-start]")
    drag(boss, 10000)
    time.sleep(1)
    now = boss.state()["view"]
    check("at the end nothing ends by itself", now["program"] == OLD and now["bars"][0]["at"] == 10000)
    boss.press("[data-op=bar-commit][data-slot='1']")
    now = boss.state()["view"]
    check("Finish takes it", (now["program"], now["preview"], now["bars"]) == (NEW, OLD, []))
    time.sleep(1.5)
    boss.press("[data-op=record-stop][data-slot='1']", twice=True)
    wait("the page says that it stopped", 20, lambda: boss.page.run("document.querySelector('[data-out=record-1] .now').textContent.startsWith('Stopped')"))

    print("a T-bar that somebody else holds")
    show.agent("mixes.tbarStart", {"mix": 1, "effect": "fade"}, "switch")
    show.agent("mixes.tbarMove", {"mix": 1, "position": 2500}, "switch")
    said, _ = wait("the page shows it", 5, lambda: (lambda t: t if "25%" in t and "an agent" in t else None)(boss.page.run(ROW + ".querySelector('.now').textContent")))
    boss.press("[data-op=bar-cancel][data-slot='1']")
    now = boss.state()["view"]
    check("an operator at the page can end it", (now["program"], now["bars"]) == (NEW, []), said)
    boss.page.clean("operator")
    second.page.clean("second operator", faults=True)
    show.stop()
    long = judge(show)
    return "%d pictures recorded" % sum(count for _, count in long)


if __name__ == "__main__":
    story(run)
