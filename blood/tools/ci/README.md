# CI for the Blood tree

`fmci` builds and tests on boat machines that are made from a saved image. It needs Python 3.11 and the `boat` command line, nothing else, and runs
on any computer. `fmci help` lists the commands; every one takes `--json`.

| File | What |
|---|---|
| `fmci` | the pool of machines, runs, reports, the slots' four verbs |
| `pool.py` | the same pipeline on a machine of the slots' pool, through its job server |
| `plan.py`, `pipelines/change.toml` | which steps a change needs; what a result means |
| `onhost.py` | runs the steps on the machine, each attempt in a new container |
| `quarantine.tsv` | failures that do not block, 14 days at most; only the coordinator lands a line |
| `image/` | the image: `build.sh` makes and saves one, `selftest.sh` proves it, `machine.sh` brings up a machine that serves `fm-sbx` |
| `.github/workflows/blood.yml` (repository root) | the workflow; it fails until the secret below exists |
| `test_ci.py`, `test_jobserver.py` | tests that need no machine: `python3 -P tools/ci/test_ci.py` |

**Results.** Each run is a folder in `FMCI_RUNS`: `report.txt` (the first screen), `report.json`, `results.jsonl` (one line for each start and
result), `junit.xml`, `logs/`. A step is `pass`, `fail`, `flaky`
(failed, then passed), `quarantined`, `skipped`, `timeout`, `blocked` (an earlier step failed), `inherited` (the quality gate fails, but the base has
the same findings; counts as green) or `infra`. Exit 0 is green, 1 is the change's fault, 4 is the machine's,
the provider's or the budget's. 4 is never green.

**Limits**, in `fmci`: no new machine when fewer than 80 VM-hours are left in the plan, 60 starts a day, `FMCI_MAX` machines at once. The quality gate
needs a `large` machine, so every change run has one.

**Tests that run out of time.** Blood gives a test 30 seconds. With the whole tree on 8 CPUs some heavy ones need more, so exactly those are tried again with 120 seconds, and
the step is then `flaky`. A `hostile:` or persistence test that fails, not one that is late, gets no second try.

**An older glibc.** The linker takes the newest version of a C function that it finds, so one `%` on fractions can make a program that does not start on the oldest
system we promise (`OLDEST_GLIBC` in `pkgs/install/release.blood`, the one place that every tool reads). `glibc_promise.sh` asks every program of the Linux release that a change
builds, right after the builds, and names the program, the symbol and both versions. By hand: `python3 -B tools/package/package.py glibc --dev dist/freemix-cli`.

**A judgement without starting a machine:** `fmci change --pool 12 --tree DIR --base COMMIT` runs the same steps, with the same report, on machine 12 of the slots' pool. DIR is any
folder that holds `blood/`: a worktree with or without changes, or a plain folder; then COMMIT is taken from the repository that holds this tool. Each step is a job in that
machine's queue, in the slot `b12-fmci`, and nothing is started or stopped (`FMCI_POOL` says where the pool's list and key are). What differs from a CI machine:
- The slot keeps its database, so results that nothing of the change reaches are not computed again. All programs are built again.
- The steps come one after the other, and jobs of others may run beside them: a step that was killed there, or lost its files, is `infra`, never the change's fault. A test of
  time that fails there needs a look at what ran beside it.
- All steps share one container with the other slots, which may have left something in it. Before the run, every Debian package is compared with the image's list; one that is
  missing or has another version ends the run, more packages are named in the report. No script installs anything (`test_ci.py`): one that lacks something says `NEEDS what` and ends with 77, which counts as a failure unless the pipeline expects it. `sh tools/ci/peers.sh` fetches the programs of others that are no Debian package, and checks each before it is used; nothing else fetches one. A script that changes the machine outside its work folder has a `changes:` mark in `MANIFEST.tsv`, says so at its top and puts it back; `outside.py` finds the others, and the test refuses them.

**A machine for one job** (`image/jobserver.py`, `alone=MINUTES`): the server waits for other jobs to finish and blocks new launches and unpacking.
Read `[alone] end: ALONE=yes ...` for the final CPU measurement. `ALONE=no` includes inconclusive runs, such as a missing counter or an unverified
control group. Check `stolen` separately for time taken by the provider. During a run, `$FM_ALONE_FILE` holds the result so far. It starts as
inconclusive. Without that variable the server made no reservation.

`POST /stop?job=ID` stops one job. `POST /stop?slot=S` stops all jobs in a slot. Jobs expire after five minutes without a client query.
The server cleans up each job's control group and checks for surviving processes. Without writable control groups it can miss detached
processes that cleared their environment. If cleanup fails, `/health` reports `quarantine` and the server refuses new jobs until the operator
investigates the remaining processes and restarts it.

**A new image:** a section in `image/CHANGELOG.md`, `image/build.sh NUMBER OUT_DIR`, the new lock files beside it, then `image =` in the pipeline. An image is
never built while a pipeline waits for it.

**On a machine that is there already:** `FMCI_MACHINE=ID fmci change` runs on that machine, if it comes from the pipeline's image. It starts nothing and
never stops that machine.

## Switching the workflow on

Only the repository's owner can do this; nothing in it happens by itself. Until it is done, `.github/workflows/blood.yml` ends at "The boat command line" and
judges nothing. It needs an administrator of the repository with `gh`, and `boat` signed in in a browser (not with a key).

1. **The key.** It can make, use, stop and delete its own build machines and read the plan's hours; it cannot spend money, make keys or change the account:

       boat api-key create freemix-ci --ttl 90d --actions sandbox.create,sandbox.read,sandbox.update,sandbox.stop,sandbox.delete-own,exec,file.write,network.write,snapshot.read,account.read

   It prints the secret (`boat_...`) once. Keep it for step 4.
2. **The environment `freemix-ci`**, for branches of this repository and for runs by hand. Settings > Environments > New environment > `freemix-ci`. Under
   "Deployment branches and tags" choose "Selected branches and tags" and add the branch rule `master`. No reviewer.
3. **The environment `freemix-ci-outside`**, for pull requests from forks. The same, and also tick "Required reviewers" and add yourself. Leave "Prevent self-review"
   off if you are the only reviewer. **Make it before step 4:** GitHub creates an environment that a workflow names, without any protection, the first time it is used.
4. **The secret, in both environments:**

       gh secret set BOAT_API_KEY --repo OWNER/REPOSITORY --env freemix-ci
       gh secret set BOAT_API_KEY --repo OWNER/REPOSITORY --env freemix-ci-outside

   Each asks for the value. Never as a repository secret (without `--env`): a fork's pull request would then get it without a reviewer.
5. **The first run**, on a commit that changes nothing below `blood/`, so that it is short (check and quality gate, on one new `large` machine):

       gh workflow run blood.yml --repo OWNER/REPOSITORY --ref master -f commit=FULL_SHA_OF_SUCH_A_COMMIT
       gh run watch --repo OWNER/REPOSITORY

**When it works:** "The boat command line" is green; "Judge the change" writes `machine bx_..., new, ready after N s`, then a line for each step that ends, then the
report, which also stands on the run's summary page. Its first word is `GREEN`. The artifact `runs` holds the logs. A pull request gets one comment with the
report, and later runs replace it. The build machine stops by itself ten minutes later.

**When it does not:**

| What the run shows | Meaning |
|---|---|
| `BOAT_API_KEY is empty` | step 4 is missing for this environment, or the secret has another name |
| `The boat key is refused` | the key ended (90 days) or was revoked: steps 1 and 4 again |
| the job does not start: "Branch ... is not allowed to deploy" | the run was not started from `master`, or the rule in step 2 names another branch |
| the job waits for a review | a fork's pull request. Read the change, then approve it. Each new commit asks again |
| `NO VERDICT: machine, provider or budget` | nothing is said about the change. The line `trouble:` has the reason; a missing right of the key is named there too |
| `RED: the change` | the report names the step, the test and the file |

### Pull requests from forks: what can go wrong, and what stands against it

Anybody can send one. The job on GitHub's runner is signed in with the boat key and checks the change out next to its own tools (`allow-unsafe-pr-checkout: true`;
without that line a fork cannot be judged). So the question is whether anything in those files can make that job do something.

- **It runs nothing of the change.** `fmci`, the pipelines and the workflow come from `master`. The change's programs, tests and scripts run only on a build machine that
  was made for this run, holds no login and no key, and is deleted afterwards.
- **You approve each run first** (`freemix-ci-outside`). Look above all for new files with odd names, links, and changes in `tools/`.
- **Files that look like a git repository.** Git obeys the `config` in any repository it finds, and that can name a program to run. Until 25 December 2026 `fmci` could be
  caught that way. Now every git call names `change/.git`, git is told to use no other (`safe.bareRepository`), and such a change is refused before git runs.
- **Links.** They are sent as links, never followed. A package list or table that is a link out of the change is refused.
- **Text.** What the change's code prints ends up in the log, the summary and the comment. The runner is told to take no commands from it, control characters are removed,
  and the comment is one block of plain text of limited size.

What is left:
- **The change's code has full control of its build machine, so it can write its own result.** GREEN on a fork's pull request is no proof. After reading and merging it,
  judge the commit on `master` by hand.
- It can use that machine, with its network, until the job's limit of 60 minutes: about 2 VM-hours. The next change of the same author needs a new approval.
- The rest rests on GitHub's runner, git and Python handling hostile files correctly. If the key did get out, it could start machines and use up the plan's hours, but not
  buy, make keys or change the account: revoke it (`boat api-key revoke ID`).

To leave forks out altogether: remove the `allow-unsafe-pr-checkout` line. Their runs then fail at the checkout; everything else works as before.

**What a run costs:** a small change about 0.3 VM-hours on a machine that has to be started, a change that reaches the daemon 0.5 to 1 (measured: 16 minutes, 0.54), a change
of `workspace.blood`, `package.lock` or the CI tools 1.5 and about 45 minutes, because everything is tested. `fmci` starts nothing when fewer than 80 VM-hours are left.

**What it does not do:** it judges pull requests and commits given by hand. A push to `master` starts nothing.

**Afterwards:** a new key every 90 days (steps 1 and 4). To switch it off: `gh workflow disable blood.yml`, or `boat api-key revoke ID`.

The job itself runs on GitHub's own runner. To run it on a boat runner instead: `boat ci connect`; `boat ci public OWNER on --users "..."`; then set the
repository variable `FMCI_DISPATCHER` to `boat-small`.

**Not proven yet:** the workflow on GitHub, and the key's list of rights, which was made from the provider's documentation. Rehearsed on 25 December 2026: the text
of its steps, with a missing key, a refused key, a fork that is behind, a commit already on the default branch, and one whole run on a build machine. On 26 December, from a developer's computer: `fmci change` starting its own machine from image 6.
