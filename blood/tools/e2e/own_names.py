"""Import this before anything that names a network or starts a thread.

Names of networks are the machine's: a second script would delete ours while it makes its own. In a mount namespace of our own nobody else
sees them, and they go with us however we end."""
import os
import subprocess

if os.geteuid() == 0:
    os.makedirs("/run/netns", exist_ok=True)
    os.unshare(os.CLONE_NEWNS)
    subprocess.run(["mount", "--make-rprivate", "/"], check=True)
    subprocess.run(["mount", "-t", "tmpfs", "names", "/run/netns"], check=True)
