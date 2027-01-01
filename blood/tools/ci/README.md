# CI for the Blood tree

`fmci` builds and tests a change. On GitHub, `.github/workflows/blood.yml` runs `fmci change --here` on `ubuntu-latest`: that builds the CI image
and runs the same pipeline in Docker on the runner. Locally, `fmci change` can still use boat machines. `fmci help` lists the commands; every one takes `--json`.

| File | What |
|---|---|
| `fmci` | the pool of machines, runs, reports, the slots' four verbs |
| `here.py` | the same pipeline on this computer, in the CI image |
| `pool.py` | the same pipeline on a machine of the slots' pool, through its job server |
| `plan.py`, `pipelines/change.toml` | which steps a change needs; what a result means |
| `onhost.py` | runs the steps on the machine, each attempt in a new container |
| `quarantine.tsv` | failures that do not block, 14 days at most; only the coordinator lands a line |
| `image/` | the image: `build.sh` makes and saves one, `selftest.sh` proves it, `machine.sh` brings up a machine that serves `fm-sbx` |
| `.github/workflows/blood.yml` (repository root) | the workflow; it needs Docker on GitHub's runner and no boat secret |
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

## The workflow on GitHub

`.github/workflows/blood.yml` needs no boat secret. Job `change` runs on `ubuntu-latest` with `contents: read` only. It builds the CI image, then
`fmci change --here` runs the same check, build, test, quality and daemon-guard steps in Docker on that runner. Job `comment` writes the report on a
pull request of this repository; it does not run the change.

A fork's pull request gets no repository secret. The change's code runs in the container on a throwaway runner. GREEN on a fork is no proof that the
change is honest: after reading and merging it, judge the commit on `master` by hand.

A first run by hand, on a commit that changes nothing below `blood/`:

    gh workflow run blood.yml --repo OWNER/REPOSITORY --ref master -f commit=FULL_SHA_OF_SUCH_A_COMMIT
    gh run watch --repo OWNER/REPOSITORY

**When it works:** "Judge the change" writes the image size and the runner's memory and disk, then a line for each step that ends, then the report.
Its first word is `GREEN`. The artifact `runs` holds the logs.

**When it does not:**

| What the run shows | Meaning |
|---|---|
| `the CI image did not build` | Docker or the Debian snapshot failed; the log ends with the build's last lines |
| `this computer has no /dev/net/tun` | the runner cannot give the container the tun device the image expects |
| `NO VERDICT` | the machine was short of something; this says nothing about the change |
| `RED: the change` | the report names the step, the test and the file |

**What it does not do:** it judges pull requests and commits given by hand. A push to `master` starts nothing.
