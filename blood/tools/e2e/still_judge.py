"""Decodes the files of still_files.py with freemix-still-probe and compares the pixels.
Usage: still_judge.py PROBE WORK
"""
import json, os, subprocess, sys
import numpy as np

probe, work = sys.argv[1:3]
cases = json.load(open(os.path.join(work, "cases.json")))
with open(os.path.join(work, "list"), "w") as out:
    for c in cases:
        out.write("%s %s.rgba\n" % (c["file"], c["file"]))
run = subprocess.run([probe, os.path.join(work, "list")], capture_output=True, text=True, timeout=600)
assert run.returncode == 0, "the probe ended with %d: %s" % (run.returncode, run.stderr[-600:])
said = {line.split("|")[0]: line.split("|")[1:] for line in run.stdout.splitlines() if "|" in line}
failed, plain, worst = 0, 0, (0, "")
for c in cases:
    got = said.get(c["file"], ["missing"])
    want = np.load(c["file"] + ".npy")
    wrong = []
    most = mean = -1
    if got[0] != "ok":
        wrong.append(" ".join(got))
    else:
        w, h, profile, pages, loss = int(got[1]), int(got[2]), got[3].split(".")[-1], int(got[4]), got[6]
        if (h, w) != want.shape[:2]:
            wrong.append("%dx%d" % (w, h))
        else:
            seen = np.fromfile(c["file"] + ".rgba", np.uint8).reshape(want.shape)
            off = np.abs(seen.astype(int) - want.astype(int))
            most, mean = int(off.max()), float(off[..., :3].mean())
            if off[..., 3].max() > 0:
                wrong.append("alpha differs by %d" % off[..., 3].max())
            if most > c["limit"]:
                wrong.append("%d of %d values differ by more than %d" % ((off > c["limit"]).sum(), off.size, c["limit"]))
        if c["profile"] and profile != c["profile"]:
            wrong.append("profile " + profile)
        if pages != c["pages"]:
            wrong.append("%d pages" % pages)
        if (c["loss"] or "-") not in loss or (not c["loss"] and loss != "-"):
            wrong.append("loss " + loss)
    if wrong:
        failed += 1
        print("FAIL %s: max %d mean %.4f; %s" % (c["name"], most, mean, "; ".join(wrong)))
    elif c["limit"] == 0:
        plain += 1
    else:
        worst = max(worst, (most, c["name"]))
        print("PASS %s: max %d mean %.4f (at most %d)" % (c["name"], most, mean, c["limit"]))
if plain:
    print("PASS %d files without a conversion are equal to the byte" % plain)
print("largest difference %d, in %s" % worst)
sys.exit(1 if failed else 0)
