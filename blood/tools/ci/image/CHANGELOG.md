# Images of the job machines

A new image is a new number, a line here and new lock files, reviewed like code. An image is never changed in place.

## Laid over image 4 by `machine.sh` (25 Dec 2026), to be part of image 5
- Blood 0.0.23 next to 0.0.19 (`toolchains`, `toolchain.sh`). 0.0.19 stays the default.
- `jobserver.py`: a job chooses its compiler (`blood=X.Y.Z`), else the tree's pin decides. Each version has its own database and packages in the slot's
  folder. A version that is not on the machine is an error; `blood` no longer downloads it by itself.

## 4 (25 Dec 2026)
- `jobserver.py`: image 3 answered 502 to every `script` job, because one name stood for two things. Now each kind of job is sent over HTTP in `test_jobserver.py`,
  and the self-test starts the image's own server and gives it scripts before anything is saved.

## 3 (24 Dec 2026), never used: see 4
- One job server for both ports, with one queue for the machine: a job starts only when the machine has the memory for it (`jobserver.py`, class Admission). `/health` shows the queue.
- The packages that `tools/package/alpha.sh` needs for arm64 and Windows.
- `up.sh` copes with the old container that the provider makes again after a resume.

## 2 (24 Dec 2026)
- The same contents as 1. The snapshot holds the image as a file (`fm/image.tar`) that `up.sh` loads: the provider's own keeping of Docker images lost the name of image 1 on the first machine made from it. Snapshot 1 was never used and is deleted.

## 1 (24 Dec 2026)
- Debian 13 by digest, all packages from snapshot.debian.org of 24 Dec 2026 00:00Z; blood 0.0.19 and bandage 0.1.0 by checksum.
- The package files come from the ordinary mirror, the dated archive is the fallback; the checksum of the dated index decides (`debs.py`).
- Every Debian package and pip wheel that the scripts in `tools/e2e` ask for. Not in it: what 15 names in `MANIFEST.tsv` download while they run (`needs.py` lists them).
- The job servers get their key on standard input when they start. No key and no login is in the image.
- The container has a network of its own instead of the machine's.
