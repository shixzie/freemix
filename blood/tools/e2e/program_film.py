"""Which files are the film of one recording. A recorder that falls far behind, or whose disk fails, goes on in another file: air.mkv, then
air-002.mkv. A script that reads air.mkv alone then judges the wrong film. The session manifest beside the files says what belongs together.

    whole_film(path)   the path, for a judge of times and lengths. Ends the script with the reason if the film went on in another file.
    film_parts(path)   every file of it in order, for a judge of what is seen, and in which order.
    film_fault(path)   the reason in words, or "", for a measurement that goes on.

`path` is a file that freemixd recorded. A take that was stopped and one that was started later are two films. Shell scripts have `film` of
lib.sh. Read the film after the recording has ended."""
import glob
import json
import os
import sys


def film_parts(path):
    path = os.path.abspath(os.fspath(path))
    folder, sessions = os.path.dirname(path), []
    for name in glob.glob(glob.escape(folder) + "/freemix-session-*.json"):
        with open(name, encoding="utf-8") as file:
            session = json.load(file)
        rows = [dict(row, path=os.path.normpath(os.path.join(folder, row["file"]))) for row in session["files"]]
        if any(row["path"] == path for row in rows):
            sessions.append((session["start_unix_ms"] or 0, name, rows))
    if not sessions:
        sys.exit("FAIL no session manifest in %s names %s" % (folder, os.path.basename(path)))
    # A script may delete a film and record another one of the same name.
    rows = max(sessions, key=lambda one: one[:2])[2]
    role = next(row["role"] for row in rows if row["path"] == path)
    films = []
    for row in (row for row in rows if row["role"] == role):
        last = films[-1][-1] if films else None
        if last and (last["reason"] == "next_file" or last["take"] == row["take"]):
            films[-1].append(row)
        else:
            films.append([row])
    return [row["path"] for row in next(film for film in films if any(row["path"] == path for row in film))]


def film_fault(path):
    parts = film_parts(path)
    if len(parts) == 1:
        return ""
    return "the recorder of %s fell behind or lost its disk and went on in another file, so no judge of one file is right: %s" % (
        os.path.basename(os.fspath(path)), ", ".join(os.path.basename(part) for part in parts))


def whole_film(path):
    fault = film_fault(path)
    if fault:
        sys.exit("FAIL " + fault)
    return path


if __name__ == "__main__":
    print(whole_film(sys.argv[1]))
