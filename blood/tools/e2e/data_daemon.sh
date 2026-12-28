#!/bin/sh
# data_feeds.sh with the real daemon and CLI: titles on air, the feed desk, a restart, and no secret anywhere.
# Outside its work folder it changes what data_feeds.sh changes: a folder in /tmp, /etc/hosts, the system's certificate authorities and addresses on the loopback interface, and puts it back at its end.
FM_DATA_MODE=daemon
export FM_DATA_MODE
. tools/e2e/data_feeds.sh
