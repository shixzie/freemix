# Sourced: puts OpenTimelineIO with its CMX3600 reader, exactly the releases we know, into an environment of its own.
# Sets $OTIO_PYTHON. Fails when they cannot be had, because nothing else judges the cut lists.
python3 -m venv "$FM_WORK/otio" >"$FM_WORK/otio.log" 2>&1 || { cat "$FM_WORK/otio.log"; fail "python3 cannot make an environment (python3-venv)"; }
"$FM_WORK/otio/bin/pip" install -q --disable-pip-version-check --only-binary :all: --require-hashes -r tools/e2e/otio_requirements.txt \
  >"$FM_WORK/otio.log" 2>&1 || { tail -5 "$FM_WORK/otio.log"; fail "cannot install OpenTimelineIO"; }
OTIO_PYTHON="$FM_WORK/otio/bin/python3"
