"""Which files are the film of one recording. A recorder that falls far behind, or whose encoder ends or whose disk fails, goes on in another
file: air.mkv, then air-002.mkv. A script that reads air.mkv alone then judges the wrong film. The session manifest beside the files says what
belongs together, not the folder: files of one recorder are one film until a file ended with `stopped`. A stop whose file has holes reads
`recording_gap`, as a file does that went on. So this takes such a take and the next one for one film: a FAIL too many, never one too few.

    whole_film(path)   the path, for a judge of times and lengths. Ends the script with the reason if the film is in several files or lacks a part.
    film_parts(path)   every file of it in order, for a judge of what is seen, and in which order.
    film_fault(path)   the reason in words, or "", for a measurement that goes on.

`path` is a file that freemixd recorded. A take that was stopped and one that was started later are two films. Shell scripts have `film` of
lib.sh. Read the film after the recording has ended. A file that the manifest names and that is not there is a failure."""
import glob
import json
import os
import sys


def film_rows(path):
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
    # Takes are numbered as they are opened, and the parts of one as well.
    for row in sorted((row for row in rows if row["role"] == role), key=lambda row: (row["take"], row["part"])):
        last = films[-1][-1] if films else None
        # An encoder that ended by itself leaves its own reason there (ffmpeg_exited, fell_behind) and not next_file.
        if last and (last["reason"] != "stopped" or last["take"] == row["take"]):
            films[-1].append(row)
        else:
            films.append([row])
    film = next(film for film in films if any(row["path"] == path for row in film))
    for row in film:
        if not os.path.exists(row["path"]):
            sys.exit("FAIL %s names %s, which is not there" % (max(sessions, key=lambda one: one[:2])[1], row["file"]))
    return film


def film_parts(path):
    return [row["path"] for row in film_rows(path)]


# What a person does next. The manifest cannot tell a busy machine from a daemon that starves its encoder.
BEHIND = "the encoder fell behind: the machine was too busy, or the daemon starved it; repeat on a quiet machine"
WORDS = {"next_file": BEHIND, "fell_behind": BEHIND, "ffmpeg_exited": "the encoder ended by itself; see the daemon's log"}


def in_words(reason):
    return "%s (%s)" % (reason, WORDS[reason]) if reason in WORDS else str(reason)


def film_fault(path):
    film, name = film_rows(path), os.path.basename(os.fspath(path))
    if len(film) > 1:
        return "%s is one of %d files of its recording, so no judge of one file is right: %s; the first ended with %s" % (
            name, len(film), ", ".join(os.path.basename(row["path"]) for row in film), in_words(film[0]["reason"]))
    # No reason yet, or `interrupted`: the daemon was killed, and the script knows that.
    if film[0]["reason"] not in (None, "stopped", "interrupted"):
        return "%s ended with %s and not with a stop, so it lacks a part of the show" % (name, in_words(film[0]["reason"]))
    return ""


def whole_film(path):
    fault = film_fault(path)
    if fault:
        sys.exit("FAIL " + fault)
    return path


if __name__ == "__main__":
    print(whole_film(sys.argv[1]))
