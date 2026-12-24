#!/bin/sh
# grade_daemon.sh for a show in linear light, for runners that start a script without arguments. Needs an
# optimised daemon: an unoptimised one leaves out too many frames.
exec sh tools/e2e/grade_daemon.sh --linear
