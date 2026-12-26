"""The job server of a build machine: upload a source tree, then check, test, build or run a script on it.

   python3 jobserver.py PORT [PORT]     one process and one queue for the whole machine; the ports differ only in name
Its keys are the lines of $FM_KEYS, a file in memory (/run/fm), never on a disk; jobs do not inherit them.
A job starts only when the machine has the memory for it (class Admission). FM_MOST is how many run at once (default 3; 1 on a timing machine).

POST /run?slot=S&mode=check|test|build|script&pkgs=a,b&k=f1;;f2&extra=--engine%20vm   body: tar.zst of `blood/`
  -> {"job": id}
&alone=MINUTES: the job waits until the machine is empty, then nothing else starts or is unpacked until it ends, at the latest after that many minutes.
GET  /job/ID -> {"state": "queued|running|done", "code": n, "seconds": s, "output": "..."}
Every request needs the X-Fm-Key header.
"""
import glob, hashlib, hmac, http.server, json, os, re, shutil, subprocess, sys, threading, time, urllib.parse, uuid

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
CACHE_GB = '6'   # of compiled objects for a slot
JOBS = {}
SLOTS = {}
SLOTS_LOCK = threading.Lock()
ENV = dict(os.environ, PATH='/root/.blood/bin:' + os.environ['PATH'], HOME='/root', BLOOD_JOBS=os.environ.get('FM_BLOOD_JOBS', '12'),
           BLOOD_TOOLCHAIN_AUTO='0')   # Otherwise `blood` downloads any version that is asked for.
TOOLCHAINS = '/root/.blood/toolchains'
VERSION = re.compile(r'^[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}$')
NAME = re.compile(r'^[a-z0-9][a-z0-9_-]{0,40}$')
MEMBER = re.compile(r'^(pkgs|apps|vendor)/[a-z0-9_-]+$')
EXTRA = {'--engine vm', '--engine native', '--all-errors', ''}
SYMBOL = re.compile(r'^[a-z0-9_.]{3,80}$')
SCRIPT_FILE = re.compile(r'^tools/e2e/[a-z0-9_-]{1,60}\.sh$')


GIB = 1024
# What a kind of job takes at its peak, in MiB. A caller may declare more (weight=MIB in the query), never less.
# Measured on 24 Dec 2026, 8 CPUs, empty database: daemon build 10,296; tests of freemixd 13,040, freemix-cli 8,274, freemix-studio 4,885, the first two
# with the gateway's 13,470; check of everything 5,470; quality gate 7,282; build of the CLI 3,434.
# On 26 Dec, Blood 0.0.23: tests of the whole tree 14,399, check of everything 6,543, quality gate 7,373.
DAEMON, WHOLE, LINT, CHECK, BUILD, SCRIPT, SMALL = 10752, 14600, 7680, 6656, 4 * GIB, 2 * GIB, GIB
SUITES = {'apps/freemixd': 13600, 'apps/freemix-cli': 8448, 'apps/freemix-studio': 5120}


def workspace(work):
    """The folders of the workspace's members, as `members:` in workspace.blood names them: pkgs/*, apps/* and single ones."""
    with open(os.path.join(work, 'workspace.blood'), encoding='utf-8') as f:
        found = re.search(r'members:\s*\[(.*?)\]', re.sub(r'//[^\n]*', '', f.read()), re.S)
    paths = [d for p in re.findall(r'"([^"]+)"', found.group(1) if found else '') for d in glob.glob(os.path.join(work, p, 'package.blood'))]
    members = sorted({os.path.relpath(os.path.dirname(d), work) for d in paths} - {'pkgs/_deps'})
    if not members:
        raise RuntimeError('workspace.blood names no members that are here')
    return members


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


def processes():
    """pid -> (name, job it belongs to, CPU ticks so far), for every process in this container. This server is not among them."""
    found = {}
    for pid in os.listdir('/proc'):
        if pid.isdigit() and int(pid) != os.getpid():
            try:
                with open('/proc/%s/stat' % pid) as f:
                    name, _, rest = f.read().partition('(')[2].rpartition(')')
                with open('/proc/%s/environ' % pid, 'rb') as f:
                    m = re.search(rb'(?:^|\0)FM_JOB=([0-9a-f]{32})', f.read())
                cells = rest.split()
                found[int(pid)] = (name, m.group(1).decode() if m else '', int(cells[11]) + int(cells[12]))
            except (OSError, ValueError, IndexError):
                pass   # It ended meanwhile.
    return found


def machine_ticks():
    """CPU ticks of the whole machine that were used, that the provider took away, and all there were; and what this container used."""
    with open('/proc/stat') as f:
        t = [int(x) for x in f.readline().split()[1:9]]
    try:
        with open('/sys/fs/cgroup/cpu.stat') as f:
            mine = int(f.readline().split()[1]) // 10000
    except (OSError, ValueError, IndexError):
        mine = 0
    return sum(t) - t[3] - t[4] - t[7], t[7], sum(t), mine


class Witness:
    """Watches the machine while an exclusive job runs, for the two lines that prove, or disprove, that it was alone."""

    def __init__(self, job, look=processes, ticks=machine_ticks, every=1.0):
        self.job, self.look, self.ticks, self.every = job, look, ticks, every
        self.others, self.stop, self.begin = {}, threading.Event(), None

    def first(self):
        before = self.look()
        time.sleep(self.every)
        busy = sorted(((t - before[p][2], n) for p, (n, _, t) in self.look().items() if p in before), reverse=True)
        busy = ['%s %d%%' % (n, round(d / self.every)) for d, n in busy if d / self.every > 5]
        with open('/proc/loadavg') as f:
            load = ' '.join(f.read().split()[:3])
        self.begin, self.last = self.ticks(), self.look()
        self.thread = threading.Thread(target=self.watch, daemon=True)
        self.thread.start()
        return '[alone] start %s: load average %s; processes above 5%% CPU: %s' % (time.strftime('%H:%M:%SZ', time.gmtime()), load, ', '.join(busy[:10]) or 'none')

    def sample(self):
        now = self.look()
        for pid, (name, job, ticks) in now.items():
            if job != self.job:
                old = self.last.get(pid, (name, job, 0))[2]
                if ticks > old:
                    self.others[(name, job)] = self.others.get((name, job), 0) + ticks - old
        self.last = now

    def watch(self):
        while not self.stop.wait(self.every):
            self.sample()

    def end(self, seconds):
        self.stop.set()
        self.thread.join()
        self.sample()
        used, stolen, there, mine = (b - a for a, b in zip(self.begin, self.ticks()))
        jobs = sorted({j for _, j in self.others if j})
        seen = sorted(((t / 100, n) for (n, _), t in self.others.items() if t >= 5 * max(1, seconds) or t >= 100), reverse=True)
        return ('[alone] end: %s; %s; outside the job container %.1f%% of the machine\'s CPU, taken by the provider %.1f%%'
                % ('no other job ran' if not jobs else 'PROCESSES OF %d OTHER JOBS RAN' % len(jobs),
                   'other processes: ' + ', '.join('%s %.1f CPU s' % (n, t) for t, n in seen[:10]) if seen else 'no other process used the CPU to speak of',
                   100 * max(0, used - mine) / max(1, there), 100 * stolen / max(1, there)))


class Admission:
    """One queue for the machine. The first in line starts when fewer than `most` jobs run, the weights of all running jobs and its own fit into
    the machine, and its weight is free now, after what running jobs may still take. A small job may pass a waiting heavy one, but not for longer
    than PATIENCE, so that a stream of small ones cannot hold it up for ever."""
    RESERVE, PATIENCE = 1280, 300

    def __init__(self, most, memory=meminfo, used=used_by_jobs, clock=time.time):
        self.most, self.memory, self.used, self.clock = most, memory, used, clock
        self.lock, self.line, self.running = threading.Lock(), [], {}
        self.preparing = {}   # Jobs whose upload is being unpacked, or waits for that: name -> what is shown of it.

    def room(self):
        return self.memory()[0] - self.RESERVE

    def holder(self):
        """The running job that has the machine for itself, if there is one."""
        return next((j for j in self.running.values() if j.get('alone')), None)

    def prepare(self, job, **about):
        """Before anything of a job is unpacked: waits while an exclusive job holds the machine or stands in line for it, since unpacking would disturb it too."""
        with self.lock:
            self.preparing[job] = dict(about, job=job, weight=0, since=self.clock(), why='')
        while True:
            with self.lock:
                first = self.holder() or next((e for e in self.line if e.get('alone')), None)
                ahead = next((n for n, e in self.preparing.items() if e['why']), job)   # By order of arrival.
                if not first and ahead == job:
                    self.preparing[job]['why'] = ''
                    return
                self.preparing[job]['why'] = 'not unpacked yet: %s has or waits for the machine alone' % first['slot'] if first else 'its turn to unpack comes next'
            time.sleep(0.5)

    def lacks(self, weight, used, alone=0):
        """Why a job of this weight cannot start now, or ''."""
        held = self.holder()
        if held:
            return '%s holds the machine alone, for %d s more at most' % (held['slot'], max(0, 60 * held['alone'] - (self.clock() - held['since'])))
        if alone and (self.running or any(not e['why'] for e in self.preparing.values())):
            return 'wants the machine alone; %d jobs run or are being unpacked' % (len(self.running) + sum(not e['why'] for e in self.preparing.values()))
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
            self.preparing.pop(job, None)
            self.line.append(dict(job=job, weight=weight, since=self.clock(), why='', **about))

    def step(self):
        """Starts what can start; returns the names."""
        started = []
        with self.lock:
            used = self.used() if self.running and self.line else {}
            blocked = 0.0
            for entry in list(self.line):
                entry['why'] = self.lacks(entry['weight'], used, entry.get('alone', 0))
                if not entry['why'] and blocked and (entry['weight'] > SMALL or blocked > self.PATIENCE or entry.get('alone')):
                    entry['why'] = 'waits behind an earlier job'
                if entry['why']:
                    # Nothing passes a job that waits for the machine alone, or it would wait for ever.
                    blocked = max(blocked, self.clock() - entry['since'], 0.001, 2 * self.PATIENCE if entry.get('alone') else 0)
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
            self.preparing.pop(job, None)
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
            tell = lambda e: dict(slot=e['slot'], what=e['what'], port=e['port'], weight_mib=e['weight'], seconds=round(now - e['since']), alone_minutes=e.get('alone', 0))
            return dict(features=['late', 'alone'], most=self.most, memory=dict(total_mib=total, free_mib=free, room_mib=self.room(), held_mib=sum(j['weight'] for j in self.running.values())),
                        running_jobs=[dict(tell(j), peak_mib=j['peak']) for j in self.running.values()],
                        queue=[dict(tell(e), position=n, why=e['why']) for n, e in enumerate(self.line + [e for e in self.preparing.values() if e['why']], 1)])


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
    env = dict(ENV, BLOOD_CACHE_DIR=os.path.join(base, 'cache'), BLOOD_CACHE_MAX_GB='off')
    if asked:
        env['BLOOD_TOOLCHAIN'] = asked
    code, out = sh(['blood', '--version'], work, 60, env)
    found = re.search(r'^blood ([0-9.]+) ', out, re.M)
    if code != 0 or not found or (asked and found.group(1) != asked) or not os.path.isdir(os.path.join(TOOLCHAINS, 'v' + found.group(1))):
        raise RuntimeError('Blood %s is not on this machine (here: %s). %s' % (asked or 'of the pin', ', '.join(sorted(os.listdir(TOOLCHAINS))), out[-300:]))
    env['BLOOD_TOOLCHAIN'] = found.group(1)
    return found.group(1), env


def ready_cache(base, work, env):
    """The slot's cache folder before a job: at most CACHE_GB of compiled objects, and every package that package.lock names, whole.
    Blood 0.0.23 keeps both in one folder. Its own limit (BLOOD_CACHE_MAX_GB) is judged when a build ends and throws the packages out first, so the next job, or the
    next build of the same script, failed with "cannot read safe package tree". So the limit is off for jobs, and the objects are pruned here, with the packages
    out of the way. No mark says that packages are there: `blood pkg fetch` compares each with its checksum, which takes 0.2 s when all are whole."""
    cache = env['BLOOD_CACHE_DIR']
    pkgs, aside = os.path.join(cache, 'v1', 'pkgs'), os.path.join(base, 'pkgs.aside')
    # The image's own copy, by checksum, so it serves a newer package.lock too: only what is new there is fetched.
    stored = next((d for d in (os.path.join(DEPS, n, 'pkgs') for n in (os.listdir(DEPS) if os.path.isdir(DEPS) else [])) if os.path.isdir(d)), '')
    shutil.rmtree(aside, ignore_errors=True)
    if os.path.isdir(os.path.join(cache, 'objs')):
        if os.path.isdir(pkgs):
            os.rename(pkgs, aside)
        sh(['blood', 'cache', 'prune'], work, 300, dict(env, BLOOD_CACHE_MAX_GB=CACHE_GB))
        shutil.rmtree(pkgs, ignore_errors=True)
        if os.path.isdir(aside):
            os.makedirs(os.path.dirname(pkgs), exist_ok=True)
            os.rename(aside, pkgs)
    for again in (False, True):
        if again:   # Damaged: `pkg fetch` finds that and does not repair it.
            shutil.rmtree(os.path.join(cache, 'v1'), ignore_errors=True)
        if stored and not os.path.isdir(pkgs):
            shutil.copytree(stored, pkgs, symlinks=True)
        code, out = sh(['blood', 'pkg', 'fetch'], work, 600, env)
        if code == 0:
            return
    raise RuntimeError('the packages of package.lock cannot be had (tried twice): ' + out[-800:])


def run(job, slot, mode, members, filters, extra, body, declared=0, port=0, asked='', late=0, alone=0):
    with slot_lock(slot):
        base = os.path.join(ROOT, slot)
        work = os.path.join(base, 'blood')
        what, witness = mode + ' ' + (','.join(members)[:120] or 'everything'), None
        try:
            JOBS[job]['state'] = 'queued'
            ADMISSION.prepare(job, slot=slot, port=port, what=what)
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
            db = os.path.join(base, 'db')
            ready_cache(base, work, env)
            whole = not members
            if not members and mode in ('check', 'test'):
                members = workspace(work)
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
                    cmd += ['-k', f] + ['--timeout=%s=%d' % (f, late)] * bool(late)
                if extra:
                    cmd += extra.split(' ')
            weight = max(weigh(mode, members, whole), declared)
            if weight > ADMISSION.room():
                raise RuntimeError('refused: this job needs %d MiB and this machine has room for %d; use a larger machine' % (weight, ADMISSION.room()))
            JOBS[job].update(state='queued', weight_mib=weight)
            ADMISSION.enter(job, weight, dict(slot=slot, port=port, alone=alone, what=mode + ' ' + ('everything' if whole else ','.join(members)[:120])))
            try:
                ADMISSION.wait(job)
                JOBS[job]['state'] = 'running'
                began = ''
                if alone:
                    witness = Witness(job)
                    began = witness.first() + '\n'
                start = time.time()
                try:
                    if mode == 'script':
                        import signal
                        p = subprocess.Popen(cmd, cwd=work, env=ENV_RUN, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
                        try:
                            # The quality gate lints the whole tree: 305 s alone, over 900 s beside another large job.
                            raw, _ = p.communicate(timeout=60 * alone if alone else 2400 if any(c.endswith('/quality.sh') for c in cmd) else 900)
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
                        code, out = sh(cmd, work, 60 * alone if alone else int(os.environ.get('FM_TIMEOUT', '2400')), env)
                except subprocess.TimeoutExpired as e:
                    code, out = 124, (e.stdout or b'').decode('utf-8', 'replace') + '\n[timeout]'
                JOBS[job]['seconds'] = round(time.time() - start, 1)
                if witness:
                    out = began + out.rstrip('\n') + '\n' + ('[alone] stopped after its %d minutes\n' % alone if code == 124 else '') + witness.end(time.time() - start) + '\n'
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
        finally:
            ADMISSION.leave(job)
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
        alone = q.get('alone', ['0'])[0]   # Minutes at most.
        bad = bad or not re.fullmatch(r'[0-9]{1,2}', alone) or int(alone) > 60
        late = q.get('late', ['0'])[0]   # Seconds for each test that `k` names, instead of Blood's 30.
        bad = bad or not re.fullmatch(r'[0-9]{1,3}', late)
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
        threading.Thread(target=run, args=(job, slot, mode, members, filters, extra, body, int(declared), self.server.server_port, asked, int(late), int(alone)), daemon=True).start()
        self.reply(200, {'job': job})


if __name__ == '__main__':
    if not keys():
        sys.exit('no key in ' + KEYS_FILE)
    threading.Thread(target=ADMISSION.watch, daemon=True).start()
    servers = [http.server.ThreadingHTTPServer(('0.0.0.0', int(port)), H) for port in sys.argv[1:]]
    for server in servers[1:]:
        threading.Thread(target=server.serve_forever, daemon=True).start()
    servers[0].serve_forever()
