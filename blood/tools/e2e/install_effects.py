"""See install_effects.sh.  install_effects.py show ROOT: a show with two approved effects in the system at ROOT.
install_effects.py effects|plain FILE: whether that recording has both effects, or never one."""
import copy
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
from program_film import whole_film

W, H = 320, 180
SCENE = 45
SHADER = """/*{
  "ISFVSN":"2",
  "INPUTS":[{"NAME":"inputImage","TYPE":"image"},
            {"NAME":"fill","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0.0}]
}*/
void main() {
    vec4 src = IMG_THIS_PIXEL(inputImage);
    gl_FragColor = vec4(fill, 0.5 * src.g, 0.25, src.a);
}
"""
# From a white picture. The plug-in is ffgl_fixture.c, which paints its value into the blue channel.
MIRROR, TINT, WHITE = (255, 255, 64), (204, 128, 64), (255, 255, 255)


def show(root):
    state = Path(root, "var/lib/freemix")
    os.environ["FM_BIN"] = str(Path(root, "usr/bin"))
    # It reads FM_BIN and FM_WORK when it is loaded.
    from modulation_daemon import ROOT, fixture
    made = Path(fixture(ROOT, 30000))
    path = made / "project.json"
    doc = json.loads(path.read_text())
    scene = doc["project"]["scenes"][-1]
    source = scene["layers"][0]
    scene["layers"] = [
        dict(copy.deepcopy(source), id=dict(value=i + 1), name=key, z_order=i, opacity=255,
             geometry=dict(translation_x=i * W // 2, width=W // 2, height=H),
             modulation=dict(routes=[], visual=dict(key=key, on=True, sound=False, values=[dict(index=0, millionths=value)])))
        for i, (key, value) in enumerate((("mirror", 250_000), ("tint", 800_000)))]
    path.write_text(json.dumps(doc))
    shutil.copytree(made, state / "show.freemix")
    where = state / "effects"
    where.mkdir(mode=0o700)
    (where / "tint.fs").write_text(SHADER)
    subprocess.run(["cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", "-DFM_SHOW_CLOCK", "-DFM_ROLE=0",
                    "-o", where / "mirror.so", "tools/e2e/ffgl_fixture.c", "-l:libGL.so.1"], check=True)
    # The shader asks for the graphics card, as a show on a real machine does. Here Mesa finds none and draws it itself.
    slots = [dict(scene=SCENE, layer=i + 1, input=52, key=key, folder="/var/lib/freemix/effects", leaf=leaf, software=software, inputs=1)
             for i, (key, leaf, software) in enumerate((("mirror", "mirror.so", True), ("tint", "tint.fs", False)))]
    grant = state / "visuals.json"
    grant.write_text(json.dumps(dict(version=1, program="/usr/bin/freemix-fx-host", slots=slots)))
    grant.chmod(0o600)
    owner = os.stat(state)
    for place in [state / "show.freemix", where, grant]:
        for one in [place, *(place.rglob("*") if place.is_dir() else [])]:
            os.chown(one, owner.st_uid, owner.st_gid)


def judge(want, path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-vf", f"format=rgb24,crop={W}:1:0:{H // 2}", "-fps_mode", "passthrough",
                          "-f", "rawvideo", "-"], check=True, capture_output=True).stdout
    stride = W * 3
    count = len(raw) // stride
    near = lambda n, x, color: all(abs(a - b) <= 2 for a, b in zip(raw[n * stride + 3 * x:n * stride + 3 * x + 3], color))
    both = sum(near(n, 80, MIRROR) and near(n, 240, TINT) for n in range(count))
    plain = sum(near(n, 80, WHITE) and near(n, 240, WHITE) for n in range(count))
    one = sum(near(n, 80, MIRROR) or near(n, 240, TINT) for n in range(count))
    print(f"{count} pictures: {both} with both effects, {one - both} with one, {plain} without")
    good = [near(n, 80, MIRROR) and near(n, 240, TINT) for n in range(count)]
    first = good.index(True) if both else count
    gap = longest = 0
    for one_good in good[first:]:
        gap = 0 if one_good else gap + 1
        longest = max(longest, gap)
    print(f"the first with both is number {first}; after it {both} of {count - first} have both, and the longest run that lacks one is {longest}")
    if want == "plain": return count >= 60 and plain == count
    # Pictures before the helpers are warm, or after a miss, are plain. Nothing else may appear. An effect that stays away for
    # more than a second, which is 30 pictures, is refused. A helper that is killed once is back sooner (18 pictures when it was
    # tried, 14 in a run without a fault), so install_effects.sh compares the helpers' PIDs for that.
    others = sum(not (near(n, 80, MIRROR) or near(n, 80, WHITE)) or not (near(n, 240, TINT) or near(n, 240, WHITE)) for n in range(1, count))
    if others: print(f"{others} pictures are neither")
    return both >= 100 and others == 0 and longest <= 30 and 2 * both > count - first


if __name__ == "__main__":
    if sys.argv[1] == "show": show(sys.argv[2])
    else: sys.exit(0 if judge(sys.argv[1], whole_film(sys.argv[2])) else 1)
