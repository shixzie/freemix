"""Reads one probe log and checks both sides' numbers. Usage: rtc_judge.py LOG NAME KIND"""
import json
import sys

path, name, kind = sys.argv[1:4]
final, browser, statuses = None, None, 0
for line in open(path):
    row = json.loads(line)
    final = row.get("final", final)
    browser = row.get("browser", browser)
    statuses += "status" in row
if not browser or "error" in browser or not final:
    print(f"FAIL {name}: {json.dumps(browser)}")
    sys.exit(1)

b, p = browser, final
if kind in ("lobby", "https", "stuck"):
    seen, loud, pics = b["seen"], p["loud"], p["pictures"]
    checks = {
        "no script error": not b["errors"],
        "voice reaches the show": loud[0] > 2000 and loud[2] > 2000,
        "camera reaches the show": pics[0] > 15 and pics[2] > 15 and p["changed"] > 30,
        "return picture shown and moving": seen["shown"] > 20 and seen["changes"] > 15,
        "removed guest is told": b["ended"] != "" and pics[3] <= 1 and loud[3] < 500,
        "removed guest leaves the links": p["goneMs"] < 100,
        # A phase begins with at most what was taken in the tick of the change.
        "muted guest is not taken": loud[1] < 500 and pics[1] <= 1,
    }
    if kind in ("lobby", "stuck"):
        checks["over webrtc"] = "connected" in seen["states"] and p["soundRequests"] == 0
        checks["return decoded"] = seen["decoded"] > 40 and seen["energy"] > 0.1
        if kind == "lobby":
            # Measured every two seconds, for which the requests of the other run do not last.
            checks["numbers for the producer"] = "round_trip_ms" in seen.get("stats", {})
        checks["call closed"] = seen["states"][-1] in ("closed", "failed", "disconnected")
        if kind == "stuck":
            # From the second permission, at 8 s, the page's own patience would leave 6 s and the lobby's 7: at most 30
            # pictures in each. To the removal it is 16 s. The page ends 10 s after the last packet: at 34 s, or at 25 if
            # the lobby had let the guest go.
            checks["requests were stuck"] = b["failed"] > 20
            checks["stayed until removed"] = b["endedAt"] > 30000
            checks["camera all the time"] = pics[2] > 230
    else:
        checks["over https"] = "connected" not in seen["states"] and p["soundRequests"] > 50
    bad = [k for k, ok in checks.items() if not ok]
    print(("FAIL" if bad else "PASS"), name, f"{len(checks) - len(bad)}/{len(checks)}", ("missing: " + ", ".join(bad)) if bad else "", flush=True)
    print("  browser", json.dumps(b))
    print("  show   ", json.dumps(p))
    sys.exit(1 if bad else 0)
ai, vi, ao, vo = (b.get(k) or {} for k in ("audioIn", "videoIn", "audioOut", "videoOut"))
t, pair = b.get("transport") or {}, b.get("pair") or {}
checks = {
    "browser connected": b["connection"] == "connected" and t.get("dtlsState") == "connected",
    "pair nominated": pair.get("state") == "succeeded" and pair.get("nominated") is True,
    "tls 1.2 and gcm": t.get("tlsVersion") == "FEFD" and t.get("srtpCipher") == "SRTP_AEAD_AES_128_GCM",
    "probe connected": p["connected"] and p["ice"] == "Connected" and p["dtls"] == "Connected",
    "status each second": statuses >= 5,
    "nothing unauthentic": p["unauthentic"] == 0,
}
if kind != "decode":
    # What it decoded, not the sampled level: the fake microphone is silent between its beeps.
    checks["browser hears"] = ai.get("packetsReceived", 0) > 200 and ai.get("totalAudioEnergy", 0) > 0.1
    checks["browser sees"] = vi.get("framesDecoded", 0) > 100 and vi.get("keyFramesDecoded", 0) >= 1
    checks["picture moves"] = b["picture"]["changes"] >= 5 and b["picture"]["contrast"] > 50
if kind in ("decode", "studio"):
    # Chromium's fake camera gives 25 pictures and its microphone one beep each second.
    checks["camera decoded"] = p["pictures"] > 150 and p["changed"] > 100 and p["shown"] > 150
    checks["microphone decoded"] = p["samples"] > 7 * 48000 and p["level"] > 5
if kind in ("source", "studio"):
    checks["tone arrives"] = b["level"] > 0.1
    checks["pattern encoded"] = p["picturesOut"] > 150 and p["keyframesOut"] >= 1
if kind != "source":
    checks["browser sends"] = ao.get("packetsSent", 0) > 200 and vo.get("packetsSent", 0) > 100
    checks["probe received"] = p["in"] > 300
if kind == "echo":
    checks["no loss"] = p["simLostIn"] == 0 and vi.get("packetsLost", 0) <= 0
if kind == "loss":
    checks["loss was simulated"] = p["simLostIn"] > 20 and p["simLostOut"] > 20
    checks["both sides asked again"] = p["nacksSent"] > 0 and p["nacksHeard"] > 0 and vi.get("nackCount", 0) > 0
    checks["both sides resent"] = p["resent"] > 0 and vo.get("retransmittedPacketsSent", 0) > 0
bad = [k for k, ok in checks.items() if not ok]
print(("FAIL" if bad else "PASS"), name, f"{len(checks) - len(bad)}/{len(checks)}", ("missing: " + ", ".join(bad)) if bad else "", flush=True)
short = {
    "transport": t, "pair": pair, "audioIn": ai, "videoIn": vi, "audioOut": ao, "videoOut": vo,
    "remoteVideo": b.get("remoteVideo"), "picture": b["picture"], "level": round(b["level"], 4), "errors": b["errors"],
}
print("  browser", json.dumps(short))
print("  probe  ", json.dumps(p))
sys.exit(1 if bad else 0)
