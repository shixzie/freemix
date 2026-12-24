#!/bin/sh
# data_feeds.sh with the real daemon and CLI: titles on air, the feed desk, a restart, and no secret anywhere.
FM_DATA_MODE=daemon
export FM_DATA_MODE
. tools/e2e/data_feeds.sh
