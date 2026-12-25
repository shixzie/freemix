"""The job server of a build machine: upload a source tree, then check, test, build or run a script on it.

   python3 jobserver.py PORT [PORT]     one process and one queue for the whole machine; the ports differ only in name
Its keys are the lines of $FM_KEYS, a file in memory (/run/fm), never on a disk; jobs do not inherit them.
A job starts only when the machine has the memory for it (class Admission). FM_MOST is how many run at once (default 3; 1 on a timing machine).

POST /run?slot=S&mode=check|test|build|script&pkgs=a,b&k=f1;;f2&extra=--engine%20vm   body: tar.zst of `blood/`
  -> {"job": id}
GET  /job/ID -> {"state": "queued|running|done", "code": n, "seconds": s, "output": "..."}
Every request needs the X-Fm-Key header.
"""
import hashlib, hmac, http.server, json, os, re, shutil, subprocess, sys, threading, time, urllib.parse, uuid

KEYS_FILE = os.environ.get('FM_KEYS', '/run/fm/keys')


def keys():
    """The keys that are accepted now, one on a line. Read for each request: a key is added or withdrawn without a restart, which would end jobs.
    No file, an empty one or a short line lets nobody in."""
    try:
        with open(KEYS_FILE) as f:
            return [l.strip().encode() for l in f if len(l.strip()) >= 32]
    except OSError:
        return []


ROOT = '/root/ws'
DEPS = '/opt/fm/deps'
JOBS = {}
SLOTS = {}
SLOTS_LOCK = threading.Lock()
ENV = dict(os.environ, PATH='/root/.blood/bin:' + os.environ['PATH'], HOME='/root', BLOOD_JOBS=os.environ.get('FM_BLOOD_JOBS', '12'),
           BLOOD_TOOLCHAIN_AUTO='0')   # Otherwise `blood` downloads any version that is asked for.
TOOLCHAINS = '/root/.blood/toolchains'
VERSION = re.compile(r'^[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$')
NAME = re.compile(r'^[a-z0-9][a-z0-9_-]{0,40}$')
MEMBER = re.compile(r'^(pkgs|apps)/[a-z0-9_-]+$')
EXTRA = {'--engine vm', '--engine native', '--all-errors', ''}
SYMBOL = re.compile(r'^[a-z0-9_.]{3,80}$')
SCRIPT_FILE = re.compile(r'^tools/e2e/[a-z0-9_-]{1,60}\.sh$')


GIB = 1024
# What a kind of job takes at its peak, in MiB. A caller may declare more (weight=MIB in the query), never less.
# Measured on 24 Dec 2026, 8 CPUs, empty database: daemon build 10,296; tests of freemixd 13,040, freemix-cli 8,274, freemix-studio 4,885, the first two
# with the gateway's 13,470; check of everything 5,470; quality gate 7,282; build of the CLI 3,434. Tests of the whole tree: not measured, taken as the daemon's.
DAEMON, WHOLE, LINT, CHECK, BUILD, SCRIPT, SMALL = 10752, 13600, 7424, 5632, 4 * GIB, 2 * GIB, GIB
SUITES = {'apps/freemixd': 13600, 'apps/freemix-cli': 8448, 'apps/freemix-studio': 5120}


def weigh(mode, members, whole):
    """The weight of a job. `whole`: its caller named no members, so it is the whole tree."""
    if mode == 'build':
        return DAEMON if members[0].startswith('freemixd_main.') else BUILD
    if mode == 'script':
        return DAEMON if members[0].endswith('/mem_daemon.sh') else LINT if members[0].endswith('/quality.sh') else SCRIPT
    if mode == 'test':
        return WHOLE if whole or len(members) > 20 else max(SUITES.get(m, SCRIPT) for m in members)
    return CHECK if whole or len(members) > 20 else SMALL


def meminfo():
    with open('/proc/meminfo') as f:
        cells = dict(l.split(':') for l in f)
    return int(cells['MemTotal'].split()[0]) // 1024, int(cells['MemAvailable'].split()[0]) // 1024


def used_by_jobs():
    """MiB resident for each job, by the FM_JOB that all its processes inherit, also those that left its process group."""
    found = {}
    for pid in os.listdir('/proc'):
        if pid.isdigit():
            try:
                with open('/proc/%s/environ' % pid, 'rb') as f:
                    m = re.search(rb'(?:^|\0)FM_JOB=([0-9a-f]{32})', f.read())
                if m:
                    with open('/proc/%s/statm' % pid) as f:
                        name = m.group(1).decode()
                        found[name] = found.get(name, 0) + int(f.read().split()[1]) * 4 // 1024
            except (OSError, ValueError, IndexError):
                pass   # It ended meanwhile.
    return found


class Admission:
    """One queue for the machine. The first in line starts when fewer than `most` jobs run, the weights of all running jobs and its own fit into
    the machine, and its weight is free now, after what running jobs may still take. A small job may pass a waiting heavy one, but not for longer
    than PATIENCE, so that a stream of small ones cannot hold it up for ever."""
    RESERVE, PATIENCE = 1280, 300

    def __init__(self, most, memory=meminfo, used=used_by_jobs, clock=time.time):
        self.most, self.memory, self.used, self.clock = most, memory, used, clock
        self.lock, self.line, self.running = threading.Lock(), [], {}

    def room(self):
        return self.memory()[0] - self.RESERVE

    def lacks(self, weight, used):
        """Why a job of this weight cannot start now, or ''."""
        if len(self.running) >= self.most:
            return '%d jobs run, %d is the most' % (len(self.running), self.most)
        held = sum(j['weight'] for j in self.running.values())
        if held + weight > self.room():
            return 'needs %d MiB; running jobs hold %d of %d' % (weight, held, self.room())
        coming = sum(max(0, j['weight'] - used.get(n, 0)) for n, j in self.running.items())
        free = self.memory()[1] - coming - self.RESERVE // 2
        # Nothing of ours runs: what else the machine does is not going to end, so waiting would not help.
        return 'needs %d MiB; %d are free after what running jobs may still take' % (weight, free) if self.running and free < weight else ''

    def enter(self, job, weight, about):
        with self.lock:
            self.line.append(dict(job=job, weight=weight, since=self.clock(), why='', **about))

    def step(self):
        """Starts what can start; returns the names."""
        started = []
        with self.lock:
            used = self.used() if self.running and self.line else {}
            blocked = 0.0
            for entry in list(self.line):
                entry['why'] = self.lacks(entry['weight'], used)
                if not entry['why'] and blocked and (entry['weight'] > SMALL or blocked > self.PATIENCE):
                    entry['why'] = 'waits behind an earlier job'
                if entry['why']:
                    blocked = max(blocked, self.clock() - entry['since'], 0.001)
                    continue
                self.line.remove(entry)
                self.running[entry['job']] = dict(entry, since=self.clock(), peak=0)
                started.append(entry['job'])
        return started

    def wait(self, job):
        while True:
            self.step()
            with self.lock:
                if job in self.running:
                    return
            time.sleep(0.5)

    def leave(self, job):
        with self.lock:
            self.line = [e for e in self.line if e['job'] != job]
            return self.running.pop(job, {}).get('peak', 0)

    def watch(self):
        """Notes the peak of every running job: the weights above come from these figures."""
        while True:
            time.sleep(1)
            if self.running:
                used = self.used()
                with self.lock:
                    for name, j in self.running.items():
                        j['peak'] = max(j['peak'], used.get(name, 0))

    def show(self):
        total, free = self.memory()
        now = self.clock()
        with self.lock:
            tell = lambda e: dict(slot=e['slot'], what=e['what'], port=e['port'], weight_mib=e['weight'], seconds=round(now - e['since']))
            return dict(most=self.most, memory=dict(total_mib=total, free_mib=free, room_mib=self.room(), held_mib=sum(j['weight'] for j in self.running.values())),
                        running_jobs=[dict(tell(j), peak_mib=j['peak']) for j in self.running.values()],
                        queue=[dict(tell(e), position=n, why=e['why']) for n, e in enumerate(self.line, 1)])


ADMISSION = Admission(1 if os.environ.get('FM_ONE_GATE') else int(os.environ.get('FM_MOST', '3')))


def slot_lock(slot):
    with SLOTS_LOCK:
        return SLOTS.setdefault(slot, threading.Lock())


def sh(cmd, cwd, timeout, env=ENV):
    p = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
    return p.returncode, p.stdout.decode('utf-8', 'replace')


def compiler(asked, base, work):
    """The Blood version of a job and its environment. The caller's choice (blood=X.Y.Z), else the tree's own pin (`toolchain:` in workspace.blood),
    else the image's default. It is then fixed for the whole job, so that a script which leaves the tree does not fall back to the default."""
    env = dict(ENV, BLOOD_CACHE_DIR=os.path.join(base, 'cache'), BLOOD_CACHE_MAX_GB='8')
    if asked:
        env['BLOOD_TOOLCHAIN'] = asked
    code, out = sh(['blood', '--version'], work, 60, env)
    found = re.search(r'^blood ([0-9.]+) ', out, re.M)
    if code != 0 or not found or (asked and found.group(1) != asked) or not os.path.isdir(os.path.join(TOOLCHAINS, 'v' + found.group(1))):
        raise RuntimeError('Blood %s is not on this machine (here: %s). %s' % (asked or 'of the pin', ', '.join(sorted(os.listdir(TOOLCHAINS))), out[-300:]))
    env['BLOOD_TOOLCHAIN'] = found.group(1)
    return found.group(1), env


def store(base, version):
    """One database for each compiler: a store of another version is built again from nothing at every change."""
    return os.path.join(base, 'db' if version == '0.0.19' else 'db-' + version)


def fetch_packages(base, work, version, env):
    """The packages that package.lock names: from the image if it has them, else fetched. Again whenever the lock file changes."""
    if version != '0.0.19':   # Since 0.0.23 they are read from the cache folder, no longer from .blood/pkgs.
        with open(os.path.join(work, 'package.lock'), 'rb') as f:
            want = version + ' ' + hashlib.sha256(f.read()).hexdigest()
        mark = os.path.join(base, 'fetched-%s.lock' % version)
        shutil.rmtree(os.path.join(work, '.blood'), ignore_errors=True)
        if os.path.isfile(mark) and open(mark).read() == want and os.path.isdir(os.path.join(env['BLOOD_CACHE_DIR'], 'v1', 'pkgs')):
            return
        code, out = sh(['blood', 'pkg', 'fetch'], work, 600, env)
        if code != 0:
            raise RuntimeError('pkg fetch failed: ' + out[-800:])
        with open(mark, 'w') as f:
            f.write(want)
        return
    with open(os.path.join(work, 'package.lock'), 'rb') as f:
        want = hashlib.sha256(f.read()).hexdigest()
    mark, pkgs = os.path.join(base, 'fetched.lock'), os.path.join(work, '.blood', 'pkgs')
    have = open(mark).read() if os.path.isfile(mark) else ''
    if have == want and os.path.isdir(pkgs):
        return
    stored = os.path.join(DEPS, want, 'pkgs')
    if os.path.isdir(stored):
        shutil.rmtree(pkgs, ignore_errors=True)
        shutil.copytree(stored, pkgs, symlinks=True)
    else:
        code, out = sh(['blood', 'pkg', 'fetch'], work, 600)
        if code != 0:
            raise RuntimeError('pkg fetch failed: ' + out[-800:])
    with open(mark, 'w') as f:
        f.write(want)


def run(job, slot, mode, members, filters, extra, body, declared=0, port=0, asked=''):
    with slot_lock(slot):
        base = os.path.join(ROOT, slot)
        work = os.path.join(base, 'blood')
        try:
            os.makedirs(base, exist_ok=True)
            tarball = os.path.join(base, 'in.tar.zst')
            with open(tarball, 'wb') as f:
                f.write(body)
            fresh = os.path.join(base, 'fresh')
            shutil.rmtree(fresh, ignore_errors=True)
            os.makedirs(fresh)
            code, out = sh(['sh', '-c', 'zstd -tq "$0" && zstd -dc "$0" | tar xf - -C "$1"', tarball, fresh], base, 300)
            if code != 0:
                # A cut upload used to be unpacked as far as it went and could still pass (slot g3-vmix, 19:40Z).
                raise RuntimeError('the upload is damaged and nothing was run; send the command again: ' + out[-400:])
            src = os.path.join(fresh, 'blood')
            if not os.path.isdir(src):
                raise RuntimeError('upload has no blood/ directory: ' + out[-400:])
            os.makedirs(work, exist_ok=True)
            code, out = sh(['rsync', '-a', '--delete', '--checksum', '--exclude', '.blood', src + '/', work + '/'], base, 300)
            if code != 0:
                raise RuntimeError('rsync failed: ' + out[-400:])
            shutil.rmtree(fresh, ignore_errors=True)
            version, env = compiler(asked, base, work)
            JOBS[job]['blood'] = version
            db = store(base, version)
            fetch_packages(base, work, version, env)
            whole = not members
            if not members and mode in ('check', 'test'):
                members = sorted(d for k in ('pkgs', 'apps') for d in (k + '/' + n for n in os.listdir(os.path.join(work, k)))
                                 if os.path.isdir(os.path.join(work, d)) and not d.endswith('/_deps'))
            env['FM_JOB'] = job
            bindir = os.path.join(base, 'bin')
            os.makedirs(bindir, exist_ok=True)
            if mode == 'build':
                # members[0] is the entry symbol, filters[0] the output name.
                cmd = ['blood', 'build', '--db', db, *os.environ.get('FM_BUILD_FLAGS', '').split(), members[0], '-o', os.path.join(bindir, filters[0])]
            elif mode == 'script':
                cmd = ['sh', members[0]]
                ENV_RUN = dict(env, FM_BIN=bindir, FM_WORK=os.path.join(base, 'scratch'), QUALITY_DB=db)
                shutil.rmtree(ENV_RUN['FM_WORK'], ignore_errors=True)
                os.makedirs(ENV_RUN['FM_WORK'])
            else:
                cmd = ['blood', mode, '--db', db, *members]
                for f in filters:
                    cmd += ['-k', f]
                if extra:
                    cmd += extra.split(' ')
            weight = max(weigh(mode, members, whole), declared)
            if weight > ADMISSION.room():
                raise RuntimeError('refused: this job needs %d MiB and this machine has room for %d; use a larger machine' % (weight, ADMISSION.room()))
            JOBS[job].update(state='queued', weight_mib=weight)
            ADMISSION.enter(job, weight, dict(slot=slot, port=port, what=mode + ' ' + ('everything' if whole else ','.join(members)[:120])))
            try:
                ADMISSION.wait(job)
                JOBS[job]['state'] = 'running'
                start = time.time()
                try:
                    if mode == 'script':
                        import signal
                        p = subprocess.Popen(cmd, cwd=work, env=ENV_RUN, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
                        try:
                            # The quality gate lints the whole tree: 305 s alone, over 900 s beside another large job.
                            raw, _ = p.communicate(timeout=2400 if any(c.endswith('/quality.sh') for c in cmd) else 900)
                            code = p.returncode
                        except subprocess.TimeoutExpired:
                            os.killpg(p.pid, signal.SIGKILL)
                            raw, _ = p.communicate()
                            code = 124
                            raw += b'\n[timeout]'
                        try:
                            os.killpg(p.pid, signal.SIGKILL)  # whatever the script left behind
                        except ProcessLookupError:
                            pass
                        out = raw.decode('utf-8', 'replace')
                    else:
                        code, out = sh(cmd, work, int(os.environ.get('FM_TIMEOUT', '2400')), env)
                except subprocess.TimeoutExpired as e:
                    code, out = 124, (e.stdout or b'').decode('utf-8', 'replace') + '\n[timeout]'
                JOBS[job]['seconds'] = round(time.time() - start, 1)
            finally:
                JOBS[job]['peak_mib'] = ADMISSION.leave(job)
            log = os.path.join(base, 'last-%s.log' % mode)
            with open(log, 'w') as f:
                f.write(out)
            lines = out.splitlines()
            keep = [l[:600] for l in lines if not l.startswith('tar: ')]
            if len(keep) > 400:
                keep = keep[:250] + ['... %d lines cut; full log in %s ...' % (len(keep) - 400, log)] + keep[-150:]
            JOBS[job].update(code=code, output='\n'.join(keep))
        except Exception as e:
            JOBS[job].update(code=99, output='service error: %s' % e)
        JOBS[job]['state'] = 'done'


class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def reply(self, code, obj):
        data = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def ok(self):
        given = self.headers.get('X-Fm-Key', '').encode()
        if not any([hmac.compare_digest(given, key) for key in keys()]):
            self.reply(403, {'error': 'forbidden'})
            return False
        return True

    def do_GET(self):
        if not self.ok():
            return
        m = re.fullmatch(r'/job/([0-9a-f]{32})', self.path)
        if m and m.group(1) in JOBS:
            return self.reply(200, JOBS[m.group(1)])
        if self.path == '/health':
            # `running` counts this port's jobs, as two separate servers would: a client that adds both ports up is right.
            return self.reply(200, dict(ADMISSION.show(), jobs=len(JOBS), running=sum(1 for j in JOBS.values() if j['state'] == 'running' and j['port'] == self.server.server_port)))
        self.reply(404, {'error': 'not found'})

    def do_POST(self):
        if not self.ok():
            return
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        slot = q.get('slot', [''])[0]
        mode = q.get('mode', ['check'])[0]
        members = [m for m in q.get('pkgs', [''])[0].split(',') if m]
        filters = [f for f in q.get('k', [''])[0].split(';;') if f]
        extra = q.get('extra', [''])[0]
        bad = u.path != '/run' or not NAME.match(slot) or extra not in EXTRA
        if mode in ('check', 'test'):
            bad = bad or any(not MEMBER.match(m) for m in members) or any(len(f) > 200 or '\n' in f for f in filters)
        elif mode == 'build':
            bad = bad or len(members) != 1 or not SYMBOL.match(members[0]) or len(filters) != 1 or not NAME.match(filters[0])
        elif mode == 'script':
            bad = bad or len(members) != 1 or not SCRIPT_FILE.match(members[0])
        else:
            bad = True
        asked = q.get('blood', [''])[0]
        bad = bad or bool(asked and not VERSION.match(asked))
        declared = q.get('weight', ['0'])[0]
        bad = bad or not re.fullmatch(r'[0-9]{1,6}', declared)
        if bad:
            return self.reply(400, {'error': 'bad request'})
        size = int(self.headers.get('Content-Length', '0'))
        if size <= 0 or size > 200 * 2**20:
            return self.reply(400, {'error': 'bad size'})
        body = self.rfile.read(size)
        want = self.headers.get('X-Fm-Sha256', '')
        if len(body) != size or (want and hashlib.sha256(body).hexdigest() != want):
            return self.reply(400, {'error': 'upload damaged on the way (size or checksum differs); send the command again'})
        job = uuid.uuid4().hex
        JOBS[job] = {'state': 'unpacking', 'code': None, 'seconds': 0, 'output': '', 'port': self.server.server_port}
        threading.Thread(target=run, args=(job, slot, mode, members, filters, extra, body, int(declared), self.server.server_port, asked), daemon=True).start()
        self.reply(200, {'job': job})


if __name__ == '__main__':
    if not keys():
        sys.exit('no key in ' + KEYS_FILE)
    threading.Thread(target=ADMISSION.watch, daemon=True).start()
    servers = [http.server.ThreadingHTTPServer(('0.0.0.0', int(port)), H) for port in sys.argv[1:]]
    for server in servers[1:]:
        threading.Thread(target=server.serve_forever, daemon=True).start()
    servers[0].serve_forever()
