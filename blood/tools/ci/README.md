# CI for the Blood tree

`fmci` builds and tests on boat machines that are made from a saved image. It needs Python 3.11 and the `boat` command line, nothing else, and runs
on any computer. `fmci help` lists the commands; every one takes `--json`.

| File | What |
|---|---|
| `fmci` | the pool of machines, runs, reports, the slots' four verbs |
| `plan.py`, `pipelines/change.toml` | which steps a change needs; what a result means |
| `onhost.py` | runs the steps on the machine, each attempt in a new container |
| `quarantine.tsv` | failures that do not block, 14 days at most; only the coordinator lands a line |
| `image/` | the image: `build.sh` makes and saves one, `selftest.sh` proves it, `machine.sh` brings up a machine that serves `fm-sbx` |
| `github/freemix-ci.yml` | the workflow, not active: GitHub reads only `.github/workflows/` |
| `test_ci.py`, `test_jobserver.py` | tests that need no machine: `python3 -P tools/ci/test_ci.py` |

**Results.** Each run is a folder in `FMCI_RUNS`: `report.txt` (the first screen), `report.json`, `results.jsonl` (one line for each start and
result), `junit.xml`, `logs/`. A step is `pass`, `fail`, `flaky`
(failed, then passed), `quarantined`, `skipped`, `timeout`, `blocked` (an earlier step failed), `inherited` (the quality gate fails, but the base has
the same findings; counts as green) or `infra`. Exit 0 is green, 1 is the change's fault, 4 is the machine's,
the provider's or the budget's. 4 is never green.

**Limits**, in `fmci`: no new machine when fewer than 80 VM-hours are left in the plan, 60 starts a day, `FMCI_MAX` machines at once.

**A new image:** a section in `image/CHANGELOG.md`, `image/build.sh NUMBER OUT_DIR`, the new lock files beside it, then `image =` in the pipeline. An image is
never built while a pipeline waits for it.

**To switch the workflow on** (the repository's owner): `boat ci connect`; `boat ci public OWNER on --users "..."`; a key from `boat api-key create freemix-ci
--preset evals --ttl 90d` as the secret `BOAT_API_KEY` of two environments, `freemix-ci` and `freemix-ci-outside` (with a required reviewer), both limited
to the default branch; then copy the file to `.github/workflows/`. To run the dispatcher on GitHub's own runner instead, set the variable `FMCI_DISPATCHER` to
`ubuntu-latest`; the first two steps are then not needed.
