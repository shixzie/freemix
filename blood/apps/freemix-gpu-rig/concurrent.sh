#!/bin/sh
# Test-only entry, explicit three-argument mode. One fresh host per case.
set -eu
set -- /usr/share/vulkan/icd.d/lvp_icd*.json
[ -f "$1" ] || { echo 'NEEDS Mesa lavapipe'; exit 77; }
export VK_DRIVER_FILES="$1"
python3 - "$FM_BIN" <<'PY'
import os, signal, subprocess, sys
from pathlib import Path
root = Path(sys.argv[1])
for case in ('stress', 'hd'):
    # Includes the worker join and process teardown; kill the whole group on timeout.
    child = subprocess.Popen([root/'freemix-gpu-rig', '--concurrent-fixture', root/'freemix-gpu-fixture', case],
                             start_new_session=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    try:
        output, _ = child.communicate(timeout=60)
    except subprocess.TimeoutExpired:
        os.killpg(child.pid, signal.SIGKILL)
        child.wait(timeout=5)
        raise SystemExit(f'{case}: supervisor deadline')
    print(output, end='', flush=True)
    if child.returncode:
        raise SystemExit(f'{case}: rig exited {child.returncode}')
    expected = ['render', 'cancel', 'expiry', 'shutdown', 'exit', 'render'] if case == 'stress' else ['render']
    if [s.split()[1] for s in output.splitlines() if s.startswith('PASS ')] != expected:
        raise SystemExit(f'{case}: missing trial')
    if case == 'hd' and 'rig host VmHWM:' not in output:
        raise SystemExit('missing host peak')
PY
