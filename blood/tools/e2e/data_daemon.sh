#!/bin/sh
# data_feeds.sh with the real daemon and CLI: titles on air, the feed desk, a restart, and no secret anywhere.
# FM_E2E_SUDO_MOUNT=1 lets it ask `sudo -n` for private mounts AND a private network. Without them HTTPS, MySQL and MariaDB are missing and it ends with 77: see data_feeds.sh.
FM_DATA_MODE=daemon
export FM_DATA_MODE
. tools/e2e/data_feeds.sh
