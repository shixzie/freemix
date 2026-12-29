#!/bin/sh
# Linux, root inside the test container. A loopback + dummy network namespace, one
# browser page and one offer. Kill all descendants when namespace init exits.
# Outside its work folder it changes a folder in /tmp, and puts it back at its end.
set -eu
umask 077
. tools/e2e/present.sh
want_root "for a network of its own"
work=$(mktemp -d /tmp/rtc-agreement.XXXXXXXX)
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
cp "$FM_BIN/freemix-rtc-probe" "$work/probe"
case "$#:${1:-}" in
  0:) ;;
  1:--climb) touch "$work/climb"; chmod 644 "$work/climb" ;;
  *) echo 'usage: rtc_agreement.sh [--climb]' >&2; exit 2 ;;
esac
chmod 755 "$work/probe"
cat > "$work/page.html" <<'HTML'
<!doctype html><meta charset="utf-8"><title>Agreement</title><body>
<script>
(async () => {
  if (localStorage.attempted) return;
  localStorage.attempted = '1';
  const codec = RTCRtpReceiver.getCapabilities('video').codecs.find(c =>
    c.mimeType === 'video/H264' && c.clockRate === 90000 &&
    c.sdpFmtpLine === 'level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f');
  if (!codec) return;
  // A bodyless POST before any offer cannot satisfy the live check.
  const control = await fetch('/connected', {method:'POST'});
  if (await control.text() !== 'parsed') return;
  const pc = window.peer = new RTCPeerConnection({iceServers: [], bundlePolicy:'max-bundle'});
  const t = pc.addTransceiver('video', {direction: 'recvonly'});
  const repair = RTCRtpReceiver.getCapabilities('video').codecs.filter(c => c.mimeType === 'video/rtx');
  const climb = location.hash === '#climb';
  t.setCodecPreferences(climb ? [codec, ...repair] : [codec]);
  const video = document.createElement('video');
  video.autoplay = video.muted = true;
  document.body.appendChild(video);
  pc.ontrack = e => { video.srcObject = new MediaStream([e.track]); };
  let pending = Promise.resolve(), remote = false, sent = false;
  const last = new Map(), observed = new WeakSet();
  function stage(key, value, allowed) {
    const safe = allowed.includes(value) ? value : 'other';
    if (last.get(key) === safe) return;
    last.set(key, safe);
    pending = pending.then(() => fetch('/stage', {method:'POST', body:key+'='+safe}))
      .then(r => r.text()).catch(() => {});
  }
  // Count nonempty candidate events without serializing any candidate.
  let count = 0, complete = false, connectedAt;
  const tally = () => stage('candidates', count, [count]);
  pc.addEventListener('icecandidate', e => {
    if (e.candidate && e.candidate.candidate !== '') count++;
    tally();
    if (!e.candidate) {
      complete = true;
      stage('gathering', 'complete', ['complete']);
    }
  });
  tally();
  function observe() {
    const dtls = t.receiver.transport;
    for (const transport of [dtls, dtls?.iceTransport]) {
      if (transport && !observed.has(transport)) {
        observed.add(transport);
        transport.addEventListener('statechange', observe);
      }
    }
    stage('mid', t.mid ?? 'unset', ['unset','0']);
    stage('direction', t.currentDirection ?? 'unset', ['unset','recvonly','sendrecv','sendonly','inactive']);
    stage('ice', pc.iceConnectionState, ['new','checking','connected','completed','disconnected','failed','closed']);
    stage('dtls', dtls?.state ?? 'unset', ['unset','new','connecting','connected','failed','closed']);
    stage('connection', pc.connectionState, ['new','connecting','connected','disconnected','failed','closed']);
    if (!remote || sent || pc.connectionState !== 'connected' || t.mid !== '0' ||
        t.currentDirection !== 'recvonly' || dtls?.state !== 'connected') return;
    connectedAt ??= performance.now();
    if (!complete && performance.now() - connectedAt < 1000) return;
    sent = true;
    pending.then(() => fetch('/connected', {method:'POST'})).catch(() => {});
  }
  for (const name of ['connectionstatechange','iceconnectionstatechange','signalingstatechange'])
    pc.addEventListener(name, observe);
  setInterval(observe, 100);
  if (climb) setInterval(async () => {
    for (const r of (await t.receiver.getStats()).values()) {
      if (r.type === 'inbound-rtp' && r.framesDecoded > 0 && [360,540,720].includes(r.frameHeight))
        stage('decoded', String(r.frameHeight), ['360','540','720']);
    }
  }, 200);
  try {
    await pc.setLocalDescription(await pc.createOffer());
    stage('local','set',['set']);
    observe();
  } catch { stage('local','error',['error']); return; }
  let answer;
  try {
    const response = await fetch('/offer', {method:'POST', body:pc.localDescription.sdp});
    stage('http', String(response.status), ['200']);
    if (!response.ok) return;
    answer = await response.text();
  } catch { stage('http','error',['error']); return; }
  try {
    await pc.setRemoteDescription({type:'answer', sdp:answer});
    stage('remote','set',['set']);
    remote = true;
  } catch (e) {
    stage('remote',e.name,['InvalidStateError','InvalidAccessError','OperationError','RTCError','TypeError','SyntaxError','NotSupportedError']);
  }
  observe();
})();
</script>
HTML
chmod 644 "$work/page.html"
mkdir "$work/home"
chown nobody:nogroup "$work/home"
chmod 711 "$work"
cd "$work"
timeout --foreground -k 3 42 unshare --net --pid --fork --kill-child --mount-proc sh -ec '
  ip link set lo up
  ip link add eth0 type dummy
  ip link set dev eth0 addrgenmode none
  # The connected prefix route is installed by the kernel, with no gateway.
  ip addr add 192.0.2.1/24 dev eth0
  ip link set eth0 up
  exec setpriv --reuid=nobody --regid=nogroup --clear-groups env -i PATH=/usr/bin:/bin HOME="$PWD/home" TMPDIR="$PWD/home" python3 -u -
' <<'PY'
import os, socket, subprocess as sp
import json, errno, re, threading
assert os.getuid() == 65534 and {name for _,name in socket.if_nameindex()} == {'lo','eth0'}
def ip(*args):
    return json.loads(sp.check_output(['/usr/sbin/ip','-j',*args]))
assert ip('-d','link','show','eth0')[0]['linkinfo']['info_kind'] == 'dummy'
routes = ip('-4','route','show','table','all') + ip('-6','route','show','table','all')
allowed = {'lo':{'127.0.0.0/8','127.0.0.1','127.255.255.255','::1'},
           'eth0':{'192.0.2.0/24','192.0.2.1','192.0.2.255','ff00::/8'}}
assert all(r['dst'] in allowed[r['dev']] and 'gateway' not in r for r in routes)
assert any(r['dst']=='192.0.2.0/24' and r['scope']=='link' for r in routes)
# Kernel route lookups only. UDP connect sends no packet.
for family,dst in [(socket.AF_INET,'198.51.100.1'),(socket.AF_INET6,'2001:db8::1')]:
    with socket.socket(family,socket.SOCK_DGRAM) as sock:
        assert sock.connect_ex((dst,9)) == errno.ENETUNREACH
print('isolation: loopback+dummy only; prefix route present; external routes=0; IPv4/IPv6 unreachable')
chrome = '/usr/lib/chromium/chromium'
print('uid', os.getuid(), sp.check_output([chrome,'--version'], text=True).strip())
# Drain stderr without storing it. Emit only fixed trap categories and known
# source basenames with bounded line/column numbers, never a runtime message.
def trap_report(stream):
    kinds = ('integer_overflow', 'out_of_bounds', 'division_by_zero', 'assertion_failed')
    files = ('agreement.blood','http.blood','desk.blood','call.blood','returns.blood',
             'vt_agreement.blood','webrtc_session.blood','webrtc_sdp.blood')
    reported = False
    for line in iter(lambda: stream.readline(2048), b''):
        if reported or not line.startswith(b'blood trap: '): continue
        text = line.decode('ascii', errors='replace')
        kind = next((k for k in kinds if text.startswith('blood trap: '+k+' in ')), 'other')
        location = 'unknown'
        match = re.search(r'(?:/| at )([a-z_]+\.blood):([1-9][0-9]{0,4})(?::([0-9]{1,4}))?(?=[:\s]|$)', text)
        if match and match[1] in files:
            location = match[1]+':'+match[2]+(':'+match[3] if match[3] else '')
        print('probe trap:', kind, location)
        reported = True

climb = os.path.isfile('climb')
mode = 'climb' if climb else 'agreement'
probe = sp.Popen(['./probe','--mode',mode,'--http','17834','--seconds','30','--script','page.html'], stdout=sp.PIPE, stderr=sp.PIPE)
reader = threading.Thread(target=trap_report, args=(probe.stderr,), daemon=True)
reader.start()
browser = None
try:
    if probe.stdout.readline().strip() != b'agreement: ready':
        raise SystemExit('probe setup failed: '+str(probe.wait(timeout=3)))
    print('agreement: ready')
    browser = sp.Popen([chrome,'--headless=new','--user-data-dir='+os.environ['HOME']+'/profile',
        '--no-first-run','--disable-extensions','--disable-background-networking','--disable-sync',
        'http://127.0.0.1:17834/'+('#climb' if climb else '')], stdout=sp.DEVNULL, stderr=sp.DEVNULL)
    required = {b'agreement: closed ended=true seats=0 current=false fresh=none selection=unchanged'}
    if climb:
        required.update([b'agreement: browser decoded=720', b'agreement: same selection for 2s',
                         b'agreement: requested=program.h264.720p.2500k matches_worker=true'])
    else:
        required.add(b'agreement: requested=program.h264.360p.500k matches_worker=false')
    for line in probe.stdout:
        required.discard(line.strip())
        if line.startswith(b'agreement: '): print(line.decode('ascii').strip())
    print('probe exit', probe.wait(timeout=2))
    reader.join(timeout=1)
    if required: raise SystemExit('missing agreement observations: '+str(sorted(required)))
    raise SystemExit(probe.returncode)
finally:
    for p in (browser, probe):
        if p and p.poll() is None:
            p.terminate()
            try: p.wait(timeout=3)
            except sp.TimeoutExpired:
                p.kill()
                p.wait(timeout=2)
PY
