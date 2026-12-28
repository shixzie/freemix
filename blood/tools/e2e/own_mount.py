"""For scripts that own_mount.sh may have started beside a mount."""
import pwd


def runs_as(pid):
    """Which user a daemon really has, for the log."""
    with open("/proc/%d/status" % pid) as f:
        rows = dict(line.rstrip("\n").split(":\t", 1) for line in f if ":\t" in line)
    return "%s runs as %s, Uid: %s CapEff: %s NoNewPrivs: %s" % (rows["Name"], pwd.getpwuid(int(rows["Uid"].split()[1])).pw_name, " ".join(rows["Uid"].split()), rows["CapEff"], rows["NoNewPrivs"])
