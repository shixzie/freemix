#!/bin/sh
# daemon_crash.sh with kills at exact system calls, failing calls and a full disk.
FM_CRASH_MODE=errors FM_CRASH_KILLS="${FM_CRASH_KILLS:-160}"
export FM_CRASH_MODE FM_CRASH_KILLS
exec sh tools/e2e/daemon_crash.sh
