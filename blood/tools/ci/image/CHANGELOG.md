# Images of the job machines

A new image is a new number, a line here and new lock files, reviewed like code. An image is never changed in place.

## 8 (not built yet)
- Blood 0.0.28, by checksum, is the only version, and the packages are those of its `package.lock`. Nothing else is meant to change.
- Until it is built, machines of image 6 fetch 0.0.28 when they start (`toolchains`).

## 7 (not built yet)
- Blood 0.0.26, by checksum, is the only version, and the packages are those of its `package.lock`.
- Until it is built, machines of image 6 fetch 0.0.26 when they start (`toolchains`).
- `apt-get install` of something that is not here always fails. Before, it did only with `FM_IMAGE_STRICT=1`. That variable means nothing any more, but `onhost.py` goes on giving it while image 6 is in use.
- `python3-rtmidi` of Debian, for `mtc_kernel.sh`; until now the script took a wheel. What `MANIFEST.tsv` names as `peer:NAME` is not in the image: `tools/ci/peers.sh` fetches it.

## 6 (26 Dec 2026)
- Blood 0.0.23, by checksum, is the only version. A tree that pins another one is an error; `blood` downloads nothing by itself (`BLOOD_TOOLCHAIN_AUTO=0`).
- The packages of `package.lock` are in the image; when the tree has a newer lock file, only what is new is fetched. A job server and a CI run copy them into the slot's cache folder (`BLOOD_CACHE_DIR`, `v1/pkgs`) when it has none, and
  check them by checksum before each job.
- Blood keeps compiled objects in the same folder, and when a build ends over `BLOOD_CACHE_MAX_GB` it deletes the packages first: the next job then fails with "cannot read
  safe package tree". So that limit is `off` for jobs, and the objects are pruned to 6 GB between jobs, with the packages out of the way.
- The job server that `machine.sh` laid over image 4: a job may name its compiler, else the tree's pin decides.
- The Debian packages are those of image 4: same archive date, same `packages.lock`. The Python packages now have the versions of `wheels.lock`, also those that others need in turn;
  only sse_starlette differs from image 4 (4.0.2, it was 4.0.1).

## 5 (26 Dec 2026), never used: see 6
- Its packages lacked the hidden entries of the cache folder. `blood pkg fetch` passed without them and so did the self-test; `blood check` did not. The self-test now runs both.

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
