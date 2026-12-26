"""The job server of a build machine: upload a source tree, then check, test, build or run a script on it.

   python3 jobserver.py PORT [PORT]     one process and one queue for the whole machine; the ports differ only in name
Its keys are the lines of $FM_KEYS, a file in memory (/run/fm), never on a disk; jobs do not inherit them.
A job starts only when the machine has the memory for it (class Admission). FM_MOST is how many run at once (default 3; 1 on a timing machine).

POST /run?slot=S&mode=check|test|build|script&pkgs=a,b&k=f1;;f2&extra=--engine%20vm   body: tar.zst of `blood/`
  -> {"job": id}
&alone=MINUTES: the job waits until the machine is empty, then nothing else starts or is unpacked until it ends, at the latest after that many minutes.
POST /stop?job=ID or /stop?slot=S -> {"stopped": [ids]}   ends jobs that wait or run, with everything they started. So does nobody asking for a job for 5 minutes.
GET  /job/ID -> {"state": "queued|running|done", "code": n, "seconds": s, "output": "..."}
Every request needs the X-Fm-Key header.
"""
import collections, glob, hashlib, hmac, http.server, json, os, re, shutil, signal, subprocess, sys, threading, time, urllib.parse, uuid
from contextlib import ExitStack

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
WAKE = {}   # job -> what its thread waits on: the end of its command, or a stop.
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
    """MiB resident for each job."""
    found = {}
    for p in processes().values():
        if p.job:
            found[p.job] = found.get(p.job, 0) + p.mib
    return found


GROUPS = '/sys/fs/cgroup/fm-jobs'   # One control group for each job. Where that cannot be made, FM_JOB in the environment and the parents must do.
IN_GROUP = re.compile(r'^0::/fm-jobs/([0-9a-f]{32})(?:/|$)', re.M)
Process = collections.namedtuple('Process', 'name job inside ticks parent mib state command started', defaults=(0,))
QUARANTINE = ''


class CleanupError(RuntimeError):
    """The server can no longer promise a clean machine."""


def quarantine(reason):
    global QUARANTINE
    QUARANTINE = 'job server quarantined: ' + reason
    raise CleanupError(QUARANTINE)


def require_healthy():
    if QUARANTINE:
        raise CleanupError(QUARANTINE)


def open_group(job):
    import errno

    if not os.path.isfile(os.path.join(os.path.dirname(GROUPS), 'cgroup.controllers')):
        return ''
    path = os.path.join(GROUPS, job)
    try:
        os.makedirs(path)
        return path
    except FileExistsError:
        quarantine('unexpected existing job group ' + path)
    except OSError as e:
        if e.errno in (errno.EPERM, errno.EACCES, errno.EROFS):
            return ''
        raise


def process(pid):
    """Read only direct ownership. An open proc directory never follows a recycled PID."""
    directory = os.open('/proc/%d' % pid, os.O_RDONLY | os.O_DIRECTORY)
    try:
        def read(file, limit=-1):
            with os.fdopen(os.open(file, os.O_RDONLY, dir_fd=directory), 'rb') as f:
                return f.read(limit)

        name, _, rest = read('stat').decode('utf-8', 'replace').partition('(')[2].rpartition(')')
        cells = rest.split()
        if cells[0] in 'ZX':
            return None
        group = IN_GROUP.search(read('cgroup').decode('utf-8', 'replace'))
        job = group.group(1) if group else ''
        if not job:
            try:
                m = re.search(rb'(?:^|\0)FM_JOB=([0-9a-f]{32})(?:\0|$)', read('environ'))
                job = m.group(1).decode() if m else ''
            except PermissionError:
                pass
        try:
            command = ' '.join(read('cmdline', 300).replace(b'\0', b' ').decode('utf-8', 'replace').split())
        except PermissionError:
            command = ''
        return Process(name, job, bool(group), int(cells[11]) + int(cells[12]), int(cells[1]), int(cells[21]) * 4 // 1024,
                       cells[0], command or name, int(cells[19]))
    finally:
        os.close(directory)


def processes():
    """pid -> Process, for all in this container but this server. `job`: whose it is, by its control group, by the FM_JOB that it inherited, or by its
    parents; Chromium and FFmpeg are started with a clean environment, and a daemon leaves its process group. `inside`: it is in its job's group."""
    found = {}
    for pid in os.listdir('/proc'):
        if pid.isdigit() and int(pid) != os.getpid():
            try:
                p = process(int(pid))
                if p:
                    found[int(pid)] = p
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                pass   # It ended meanwhile.
    for pid, p in list(found.items()):
        above, steps = p, 0
        while not above.job and above.parent in found and found[above.parent].started <= above.started and steps < 64:
            above, steps = found[above.parent], steps + 1
        if above.job and not p.job:
            found[pid] = p._replace(job=above.job)
    return found


def owned(pid, p, job, depth=0):
    """Verify each parent link again after checking its owner: it might have exited and its PID been reused."""
    if p.job:
        return p.job == job
    if depth >= 64 or p.parent <= 1 or p.parent == os.getpid():
        return False
    parent = process(p.parent)
    if not parent or parent.started > p.started or not owned(p.parent, parent, job, depth + 1):
        return False
    now = process(pid)
    return now and now.started == p.started and now.parent == p.parent and now.job in ('', job)


def terminate(pid, p):
    # Never signal a number, even after a fresh check. On old kernels rely on cgroup.kill or fail closed.
    if not hasattr(os, 'pidfd_open') or not hasattr(signal, 'pidfd_send_signal'):
        return
    try:
        fd = os.pidfd_open(pid)
        try:
            now = process(pid)
            if now and now.started == p.started and owned(pid, now, p.job):
                signal.pidfd_send_signal(fd, signal.SIGKILL)
        finally:
            os.close(fd)
    except OSError:
        pass   # The next scan decides whether cleanup succeeded.


def clear(which):
    """Return (job, command) pairs only after verifying cleanup. An incomplete scan cannot certify success."""
    try:
        return sweep(which)
    except Exception as e:
        quarantine('cleanup failed: %s' % e)


def sweep(which):
    ended, until = {}, time.monotonic() + 10
    while True:
        snapshot = processes()
        there = {pid: p for pid, p in snapshot.items() if p.job and which(p.job)}
        ended.update({(pid, p.started): (p.job, p.command) for pid, p in there.items()})
        # A reparented child may lose its only ownership evidence. Keep waiting for it but never signal it from history.
        remaining = [pid for pid, p in snapshot.items() if (pid, p.started) in ended]
        try:
            groups = [g for g in os.listdir(GROUPS) if re.fullmatch('[0-9a-f]{32}', g) and which(g)]
        except FileNotFoundError:
            groups = []
        if not remaining and not groups:
            return list(ended.values())
        if time.monotonic() >= until:
            raise RuntimeError('remaining PIDs %s, groups %s' % (sorted(remaining), groups))
        for g in groups:
            path = os.path.join(GROUPS, g)
            try:
                with open(os.path.join(path, 'cgroup.kill'), 'w') as f:
                    f.write('1')
            except OSError:
                pass
            for folder, _, _ in os.walk(path, topdown=False):
                try:
                    os.rmdir(folder)
                except OSError:
                    pass   # Not empty yet.
        # Clean-environment children need their parents alive for the ownership check.
        for pid, p in sorted(there.items(), key=lambda item: (item[1].started, item[0]), reverse=True):
            terminate(pid, p)
        time.sleep(0.05)


class Stopped(Exception):
    """Somebody stopped the job, or nobody waits for it any more."""


ABANDONED = 300   # Seconds without a question about a job; every client asks each 4 seconds, also while the job waits.


def halted(job):
    return JOBS.get(job, {}).get('stop', '')


STOP_LOCK = threading.Lock()   # Accepting a stop and publishing 'done' must have a single order.


def check_stop(job):
    why = halted(job)
    if why:
        raise Stopped(why)


def halt(job, why):
    """Ends a job wherever it is: in line, being unpacked or running."""
    with STOP_LOCK:
        j = JOBS.get(job, {})
        if j.get('state', 'done') == 'done' or j.get('stop'):
            return False
        j['stop'] = why
        WAKE.setdefault(job, threading.Event()).set()
        return True


def halt_abandoned():
    for job, j in list(JOBS.items()):
        if j['state'] != 'done' and time.time() - j.get('asked', time.time()) > ABANDONED:
            halt(job, 'nobody has asked for it for %d minutes: its client is gone' % (ABANDONED // 60))


def execute(cmd, cwd, env, limit, job, last=lambda: None, ready=lambda group: None):
    """Runs the command of a job until it ends, for `limit` seconds, or until somebody stops it. -> exit code, output.
    Whatever it started ends with it, also what left its process group or cleaned its environment. `last` is called before that."""
    require_healthy()
    if not os.path.isdir('/proc/self'):
        raise RuntimeError('job cleanup requires Linux /proc')
    done = WAKE.setdefault(job, threading.Event())
    raw, threads, p = [], [], None

    def read():
        for part in iter(lambda: p.stdout.read1(65536), b''):
            raw.append(part)

    def wait():
        p.wait()
        done.set()

    group = open_group(job)
    try:
        ready(group)
        if group:
            cmd = ['sh', '-c', 'echo $$ >"$0/cgroup.procs" || { echo "service error: cannot enter job cgroup" >&2; exit 99; }; exec "$@"', group, *cmd]
        require_healthy()
        if halted(job):
            raise Stopped(halted(job))
        p = subprocess.Popen(cmd, cwd=cwd, env=dict(env, FM_JOB=job), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, start_new_session=True)
        for target in (read, wait):
            thread = threading.Thread(target=target, daemon=True)
            thread.start()
            threads.append(thread)
        done.wait(limit)
        code, why = (p.returncode, '') if p.returncode is not None else (130, '\n[stopped: %s]' % halted(job)) if halted(job) else (124, '\n[timeout]')
        last()
    finally:
        try:
            clear(lambda j: j == job)
        finally:
            if p is not None:
                for thread in threads:
                    thread.join(1 if QUARANTINE else 5)
                if not threads or not threads[0].is_alive():
                    p.stdout.close()
                if p.poll() is None or any(t.is_alive() for t in threads):
                    quarantine('unfinished command or output pipe for ' + job)
    return code, b''.join(raw).decode('utf-8', 'replace') + why


def number_in(path, key):
    with open(path) as f:
        for line in f:
            fields = line.split()
            if len(fields) == 2 and fields[0] == key and fields[1].isdigit():
                return int(fields[1])
    raise ValueError('missing or invalid %s in %s' % (key, path))


def figures(job):
    """CPU seconds so far: of the whole machine, of this container, of the job's group; what the provider took away, and all there were."""
    with open('/proc/stat') as f:
        fields = f.readline().split()
        if len(fields) < 9 or fields[0] != 'cpu' or not all(x.isdigit() for x in fields[1:9]):
            raise ValueError('invalid /proc/stat')
        t = [int(x) / HZ for x in fields[1:9]]
    return (sum(t) - t[3] - t[4] - t[7], number_in('/sys/fs/cgroup/cpu.stat', 'usage_usec') / 1e6,
            number_in(os.path.join(GROUPS, job, 'cpu.stat'), 'usage_usec') / 1e6, t[7], sum(t))


HZ = os.sysconf('SC_CLK_TCK')


class Witness:
    """Watches the machine while an exclusive job runs, for the two lines that prove, or disprove, that it was alone. In processors, on average:
    `others` is what this container used and the job did not, by the control groups' own counters, so nothing is too short to be seen. `outside` is what the
    machine did beside this container. It compares two clocks: over 10 seconds it was wrong by up to a processor, over minutes by some hundredths."""
    OTHERS = 0.10    # Of 8: no more than what the provider takes away on a good day. This server itself uses 0.02.
    BURST = 0.50     # Of `others` in any 10 seconds: a short load spoils a timing and vanishes in an average.
    OUTSIDE = 0.50   # Judged from 60 seconds on. The provider's own services use 0.1 to 0.25; it was 1.5 and more on machines whose disk was full.

    def __init__(self, job, file='', look=processes, count=figures, clock=time.monotonic, script=''):
        self.job, self.file, self.look, self.count, self.clock = job, file, look, count, clock
        self.seen, self.stop, self.worst, self.marks = {}, threading.Event(), 0.0, []
        self.thread, self.verified = None, False
        # This script moves to a sibling cgroup, possibly between two samples.
        self.problem = 'browser_memory.sh uses separate control groups' if os.path.basename(script) == 'browser_memory.sh' else ''

    def first(self, ended=()):
        before = self.look()
        time.sleep(1)
        self.last = self.look()
        busy = sorted(((p.ticks - before[n].ticks) * 100 / HZ, p.name) for n, p in self.last.items() if n in before)[::-1]
        busy = ['%s %d%%' % (n, share) for share, n in busy if share > 5]
        with open('/proc/loadavg') as f:
            load = ' '.join(f.read().split()[:3])
        return '[alone] start %s: load average %s; processes above 5%% CPU: %s; ended before it: %s' % (
            time.strftime('%H:%M:%SZ', time.gmtime()), load, ', '.join(busy[:10]) or 'none', ', '.join('%s (%s)' % (c[:60], whose(j)) for j, c in ended[:10]) or 'nothing')

    def ready(self, group):
        """execute has tried to create the group. Take the baseline and publish before Popen."""
        self.start(group)
        self.thread = threading.Thread(target=self.watch, daemon=True)
        self.thread.start()

    def close(self):
        self.stop.set()
        if self.thread and self.thread.ident is not None:
            self.thread.join()
        if self.file:
            for path in (self.file, self.file + '.new'):
                try:
                    os.unlink(path)
                except OSError:
                    pass

    def publish(self, words):
        self.words = words
        if self.file:
            with open(self.file + '.new', 'w') as f:
                f.write(words + '\n')
            os.replace(self.file + '.new', self.file)

    def start(self, group):
        self.there, self.lock = set(self.last), threading.Lock()
        self.zero = self.clock()
        self.marks = [(self.zero, 0.0, 0.0)]
        if group != os.path.join(GROUPS, self.job):
            self.problem = 'job control group unavailable'
        try:
            if not self.problem:
                self.begin = self.previous = self.count(self.job)
        except (OSError, ValueError, OverflowError) as e:
            self.problem = 'CPU accounting unavailable: %s' % e
        self.publish('ALONE=no inconclusive: ' + (self.problem or 'job control group not yet verified'))

    def sample(self, last=False):
        with self.lock:
            if self.stop.is_set():
                return
            if last:   # The job's group, with its counter, goes away after this.
                self.stop.set()
            if self.problem:
                return
            try:
                now = self.look()
                current = self.count(self.job)
                if any(b < a for a, b in zip(self.previous, current)):
                    raise ValueError('CPU counter went backwards')
                self.previous = current
            except (OSError, ValueError, OverflowError) as e:
                self.problem = 'CPU accounting unavailable: %s' % e
                self.publish('ALONE=no inconclusive: ' + self.problem)
                return
            for pid, p in now.items():
                old = self.last.get(pid)
                more = (p.ticks - (old.ticks if old else 0)) / HZ
                if p.job == self.job:
                    if not p.inside:
                        self.problem = 'job process outside its control group'
                        self.publish('ALONE=no inconclusive: ' + self.problem)
                        return
                    self.verified = True
                elif more > 0:
                    key = (pid, p.job, p.command)
                    self.seen[key] = self.seen.get(key, 0) + more
            self.last = now
            used, container, mine, stolen, there = (b - a for a, b in zip(self.begin, current))
            self.marks.append((self.clock(), max(0, container - mine), max(0, used - container)))
            t, inside, outside = self.marks[-1]
            while len(self.marks) > 2 and t - self.marks[1][0] >= 10:
                self.marks.pop(0)
            t0, inside0, _ = self.marks[0]
            if t - t0 >= 9:
                self.worst = max(self.worst, (inside - inside0) / (t - t0))
            seconds = max(1, t - self.zero)
            others, outside = inside / seconds, outside / seconds
            yes = others <= self.OTHERS and (outside <= self.OUTSIDE or seconds < 60) and self.worst <= self.BURST
            if self.verified:
                self.publish('ALONE=%s others=%.2f outside=%.2f worst10s=%.2f stolen=%.1f%%' % (
                    'yes' if yes else 'no', others, outside, self.worst, 100 * stolen / max(1, there)))

    def watch(self):
        while not self.stop.wait(1):
            self.sample()

    def end(self):
        self.sample(last=True)
        most = sorted(((s, key) for key, s in self.seen.items() if s >= 0.05), reverse=True)
        return '[alone] end: %s (processors on average; yes: others up to %.2f and never over %.2f for 10 s, outside the container up to %.2f from 60 s on); others: %s' % (
            self.words, self.OTHERS, self.BURST, self.OUTSIDE, '; '.join('%s, `%s`, %.1f CPU s, %s' % (
                whose(job), command[:90], s, 'there at the start' if pid in self.there else 'came later') for s, (pid, job, command) in most[:10]) or 'none')


def whose(job):
    j = JOBS.get(job)
    return '%s: %s' % (j['slot'], j['what']) if j and 'slot' in j else 'a job of an earlier job server' if job else 'no job: started past the queue'


class Admission:
    """One queue for the machine. The first in line starts when fewer than `most` jobs run, the weights of all running jobs and its own fit into
    the machine, and its weight is free now, after what running jobs may still take. A small job may pass a waiting heavy one, but not for longer
    than PATIENCE, so that a stream of small ones cannot hold it up for ever."""
    RESERVE, PATIENCE = 1280, 300

    def __init__(self, most, memory=meminfo, used=used_by_jobs, clock=time.time, halted=halted):
        self.most, self.memory, self.used, self.clock, self.halted = most, memory, used, clock, halted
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
            require_healthy()
            if self.halted(job):
                raise Stopped(self.halted(job))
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
            require_healthy()
            if self.halted(job):
                raise Stopped(self.halted(job))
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
            halt_abandoned()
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
            return dict(features=['late', 'alone', 'stop'], most=self.most, memory=dict(total_mib=total, free_mib=free, room_mib=self.room(), held_mib=sum(j['weight'] for j in self.running.values())),
                        running_jobs=[dict(tell(j), peak_mib=j['peak']) for j in self.running.values()],
                        queue=[dict(tell(e), position=n, why=e['why']) for n, e in enumerate(self.line + [e for e in self.preparing.values() if e['why']], 1)])


ADMISSION = Admission(1 if os.environ.get('FM_ONE_GATE') else int(os.environ.get('FM_MOST', '3')))


def slot_lock(slot):
    with SLOTS_LOCK:
        return SLOTS.setdefault(slot, threading.Lock())


def sh(cmd, cwd, timeout, env=ENV):
    job = env.get('FM_JOB')
    if job:
        check_stop(job)
        code, out = execute(cmd, cwd, env, timeout, job)
        # Each command sets its event on exit. Stops persist in JOBS across commands.
        WAKE.pop(job, None)
        check_stop(job)
        if code == 124 and out.endswith('[timeout]'):
            raise subprocess.TimeoutExpired(cmd, timeout)
        return code, out
    p = subprocess.run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
    return p.returncode, p.stdout.decode('utf-8', 'replace')


def compiler(asked, base, work, job=''):
    """The Blood version of a job and its environment. The caller's choice (blood=X.Y.Z), else the tree's own pin (`toolchain:` in workspace.blood),
    else the image's default. It is then fixed for the whole job, so that a script which leaves the tree does not fall back to the default."""
    env = dict(ENV, BLOOD_CACHE_DIR=os.path.join(base, 'cache'), BLOOD_CACHE_MAX_GB='off')
    # A parent job may have selected its own compiler. Let this workspace resolve its pin.
    env.pop('BLOOD_TOOLCHAIN', None)
    env.pop('FM_JOB', None)
    if job:
        env['FM_JOB'] = job
    if asked:
        env['BLOOD_TOOLCHAIN'] = asked
    code, out = sh(['blood', '--version'], work, 60, env)
    found = re.search(r'^blood ([0-9.]+) ', out, re.M)
    if code != 0 or not found or (asked and found.group(1) != asked) or not os.path.isdir(os.path.join(TOOLCHAINS, 'v' + found.group(1))):
        raise RuntimeError('Blood %s is not on this machine (here: %s). %s' % (asked or 'of the pin', ', '.join(sorted(os.listdir(TOOLCHAINS))), out[-300:]))
    env['BLOOD_TOOLCHAIN'] = found.group(1)
    return found.group(1), env


def tree(cmd, base, env):
    """Large copies and deletions also belong to the job and can be stopped."""
    code, out = sh(cmd, base, 300, env)
    if code:
        raise RuntimeError('%s failed: %s' % (cmd[0], out[-400:]))


def ready_cache(base, work, env):
    """The slot's cache folder before a job: at most CACHE_GB of compiled objects, and every package that package.lock names, whole.
    Blood 0.0.23 keeps both in one folder. Its own limit (BLOOD_CACHE_MAX_GB) is judged when a build ends and throws the packages out first, so the next job, or the
    next build of the same script, failed with "cannot read safe package tree". So the limit is off for jobs, and the objects are pruned here, with the packages
    out of the way. No mark says that packages are there: `blood pkg fetch` compares each with its checksum, which takes 0.2 s when all are whole."""
    cache = env['BLOOD_CACHE_DIR']
    pkgs, aside = os.path.join(cache, 'v1', 'pkgs'), os.path.join(base, 'pkgs.aside')
    # The image's own copy, by checksum, so it serves a newer package.lock too: only what is new there is fetched.
    stored = next((d for d in (os.path.join(DEPS, n, 'pkgs') for n in (os.listdir(DEPS) if os.path.isdir(DEPS) else [])) if os.path.isdir(d)), '')
    if os.path.isdir(aside):
        tree(['rm', '-rf', aside], base, env)
    if os.path.isdir(os.path.join(cache, 'objs')):
        if os.path.isdir(pkgs):
            os.rename(pkgs, aside)
        try:
            sh(['blood', 'cache', 'prune'], work, 300, dict(env, BLOOD_CACHE_MAX_GB=CACHE_GB))
        finally:
            if os.path.isdir(aside):
                shutil.rmtree(pkgs, ignore_errors=True)
                os.makedirs(os.path.dirname(pkgs), exist_ok=True)
                os.rename(aside, pkgs)
    for again in (False, True):
        if again:   # Damaged: `pkg fetch` finds that and does not repair it.
            tree(['rm', '-rf', os.path.join(cache, 'v1')], base, env)
        if stored and not os.path.isdir(pkgs):
            os.makedirs(os.path.dirname(pkgs), exist_ok=True)
            tree(['cp', '-a', stored, pkgs], base, env)
        code, out = sh(['blood', 'pkg', 'fetch'], work, 600, env)
        if code == 0:
            return
    raise RuntimeError('the packages of package.lock cannot be had (tried twice): ' + out[-800:])


def run(job, slot, mode, members, filters, extra, body, declared=0, port=0, asked='', late=0, alone=0):
    with ExitStack() as held:
        base = os.path.join(ROOT, slot)
        work = os.path.join(base, 'blood')
        log = os.path.join(base, 'last-%s.log' % mode)
        what, witness = mode + ' ' + (','.join(members)[:120] or 'everything'), None
        try:
            JOBS[job].update(state='queued', slot=slot, what=what)
            lock = slot_lock(slot)
            while not lock.acquire(timeout=0.1):
                require_healthy()
                check_stop(job)
            held.callback(lock.release)
            ADMISSION.prepare(job, slot=slot, port=port, what=what)
            require_healthy()
            check_stop(job)
            os.makedirs(base, exist_ok=True)
            if os.path.lexists(log):
                os.unlink(log)
            env = dict(ENV, FM_JOB=job)
            tarball = os.path.join(base, 'in.tar.zst')
            with open(tarball, 'wb') as f:
                for offset in range(0, len(body), 2**20):
                    check_stop(job)
                    f.write(body[offset:offset + 2**20])
            fresh = os.path.join(base, 'fresh')
            if os.path.isdir(fresh):
                tree(['rm', '-rf', fresh], base, env)
            os.makedirs(fresh)
            code, out = sh(['sh', '-c', 'zstd -tq "$0" && zstd -dc "$0" | tar xf - -C "$1"', tarball, fresh], base, 300, env)
            if code != 0:
                # A cut upload used to be unpacked as far as it went and could still pass (slot g3-vmix, 19:40Z).
                raise RuntimeError('the upload is damaged and nothing was run; send the command again: ' + out[-400:])
            src = os.path.join(fresh, 'blood')
            if not os.path.isdir(src):
                raise RuntimeError('upload has no blood/ directory: ' + out[-400:])
            os.makedirs(work, exist_ok=True)
            code, out = sh(['rsync', '-a', '--delete', '--checksum', '--exclude', '.blood', src + '/', work + '/'], base, 300, env)
            if code != 0:
                raise RuntimeError('rsync failed: ' + out[-400:])
            tree(['rm', '-rf', fresh], base, env)
            version, env = compiler(asked, base, work, job)
            JOBS[job]['blood'] = version
            db = os.path.join(base, 'db')
            ready_cache(base, work, env)
            check_stop(job)
            whole = not members
            if not members and mode in ('check', 'test'):
                members = workspace(work)
            bindir = os.path.join(base, 'bin')
            os.makedirs(bindir, exist_ok=True)
            if mode == 'build':
                # members[0] is the entry symbol, filters[0] the output name.
                cmd = ['blood', 'build', '--db', db, *os.environ.get('FM_BUILD_FLAGS', '').split(), members[0], '-o', os.path.join(bindir, filters[0])]
            elif mode == 'script':
                cmd = ['sh', members[0]]
                scratch = os.path.join(base, 'scratch')
                if os.path.isdir(scratch):
                    tree(['rm', '-rf', scratch], base, env)
                os.makedirs(scratch)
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
                check_stop(job)
                JOBS[job]['state'] = 'running'
                began = ''
                if alone:
                    # Admission is not proof of process ownership. Only reap our completed jobs.
                    # Unexpected processes count against the measurement instead.
                    ended = clear(lambda j: j != job and JOBS.get(j, {}).get('state') == 'done')
                    state = os.path.join(base, 'alone-%s.txt' % job)
                    witness = Witness(job, state, script=members[0] if mode == 'script' else '')
                    began = witness.first(ended) + '\n'
                    env['FM_ALONE_FILE'] = state   # A script reads there whether it is alone so far.
                start = time.time()
                # The quality gate lints the whole tree: 305 s alone, over 900 s beside another large job.
                limit = 60 * alone if alone else int(os.environ.get('FM_TIMEOUT', '2400')) if mode != 'script' else 2400 if members[0].endswith('/quality.sh') else 900
                if mode == 'script':
                    env.update(FM_BIN=bindir, FM_WORK=scratch, QUALITY_DB=db)
                check_stop(job)
                callbacks = dict(ready=witness.ready, last=lambda: witness.sample(last=True)) if witness else {}
                code, out = execute(cmd, work, env, limit, job, **callbacks)
                JOBS[job]['seconds'] = round(time.time() - start, 1)
                if witness:
                    out = began + out.rstrip('\n') + '\n' + ('[alone] stopped after its %d minutes\n' % alone if code == 124 else '') + witness.end() + '\n'
            finally:
                if witness:
                    witness.close()
                JOBS[job]['peak_mib'] = ADMISSION.leave(job)
            with open(log, 'w') as f:
                f.write(out)
            lines = out.splitlines()
            keep = [l[:600] for l in lines if not l.startswith('tar: ')]
            if len(keep) > 400:
                keep = keep[:250] + ['... %d lines cut; full log in %s ...' % (len(keep) - 400, log)] + keep[-150:]
            JOBS[job].update(code=code, output='\n'.join(keep))
        except Stopped as e:
            JOBS[job].update(code=130, output='[stopped: %s]' % e)
        except Exception as e:
            JOBS[job].update(code=99, output='service error: %s' % e)
        finally:
            ADMISSION.leave(job)
            with STOP_LOCK:
                j = JOBS[job]
                if j.get('stop') and j.get('code') != 99:
                    j.update(code=130, output='[stopped: %s]' % j['stop'])
                j['state'] = 'done'
                WAKE.pop(job, None)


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
            JOBS[m.group(1)]['asked'] = time.time()
            return self.reply(200, JOBS[m.group(1)])
        if self.path == '/health':
            # `running` counts this port's jobs, as two separate servers would: a client that adds both ports up is right.
            return self.reply(200, dict(ADMISSION.show(), quarantine=QUARANTINE, jobs=len(JOBS), running=sum(1 for j in JOBS.values() if j['state'] == 'running' and j['port'] == self.server.server_port)))
        self.reply(404, {'error': 'not found'})

    def do_POST(self):
        if not self.ok():
            return
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        if u.path == '/stop':
            job, slot = q.get('job', [''])[0], q.get('slot', [''])[0]
            found = [n for n, j in list(JOBS.items()) if n == job or slot and j.get('slot') == slot]
            found = [n for n in found if halt(n, 'on request')]
            until = time.time() + 15
            while any(JOBS[n]['state'] != 'done' for n in found) and time.time() < until:
                time.sleep(0.1)
            return self.reply(200, dict(stopped=found, still=[n for n in found if JOBS[n]['state'] != 'done']))
        if u.path == '/run' and QUARANTINE:
            return self.reply(503, {'error': QUARANTINE})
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
        JOBS[job] = {'state': 'unpacking', 'code': None, 'seconds': 0, 'output': '', 'slot': slot, 'what': mode + ' ' + ','.join(members)[:120], 'asked': time.time(), 'port': self.server.server_port}
        threading.Thread(target=run, args=(job, slot, mode, members, filters, extra, body, int(declared), self.server.server_port, asked, int(late), int(alone)), daemon=True).start()
        self.reply(200, {'job': job})


def serve(ports):
    import contextlib
    import fcntl

    if not ports:
        sys.exit('specify at least one port')
    if not keys():
        sys.exit('no key in ' + KEYS_FILE)
    # One lock even for disjoint ports. Bind every port before touching jobs of a possible older, lockless server.
    with open('/run/fm-jobserver.lock', 'a') as lock, contextlib.ExitStack() as stack:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        servers = [stack.enter_context(http.server.ThreadingHTTPServer(('0.0.0.0', int(port)), H)) for port in ports]
        clear(lambda j: True)
        threading.Thread(target=ADMISSION.watch, daemon=True).start()
        for server in servers[1:]:
            threading.Thread(target=server.serve_forever, daemon=True).start()
        servers[0].serve_forever()


if __name__ == '__main__':
    serve(sys.argv[1:])
