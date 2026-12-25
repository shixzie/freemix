#!/bin/sh
# grade_daemon.sh with a 1280x720 picture, which the daemon grades by a table, for runners that start a script
# without arguments. Needs an optimised daemon: an unoptimised one leaves out too many frames.
exec sh tools/e2e/grade_daemon.sh --large
