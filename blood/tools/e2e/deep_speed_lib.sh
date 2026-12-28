# Shared by the speed scripts of the linear renderer.
machine() {
    { grep -m1 "model name" /proc/cpuinfo || uname -m; } | cut -d: -f2; echo "cpus $(nproc), $(free -g | awk '/Mem:/{print $2}') GiB, avx2 $(grep -c -m1 avx2 /proc/cpuinfo), threads ${BLOOD_THREADS:-all}"
}
# Per cent of all CPUs in use over two seconds.
usage() {
    a=$(awk '/^cpu /{print $2+$3+$4+$7+$8, $2+$3+$4+$5+$6+$7+$8}' /proc/stat); sleep 2
    b=$(awk '/^cpu /{print $2+$3+$4+$7+$8, $2+$3+$4+$5+$6+$7+$8}' /proc/stat)
    echo "$a $b" | awk '{printf "%d", ($3-$1)*100/($4-$2+0.001)}'
}
busy() { echo "$1: $(usage)% of all CPUs busy, $(uptime | sed 's/.*load/load/')"; }
quiet() {
    n=0
    while [ "$(usage)" -gt 6 ] && [ $n -lt 60 ]; do n=$((n+1)); sleep 1; done
    busy "before"
}
build_test() { BLOOD_TEST_TIMEOUT_MS=700000 BLOOD_NO_VERDICT_CACHE=1 blood test --release --db "$FM_WORK/db" "$1" -k "$2" >"$FM_WORK/build.log" 2>&1 || { tail -n 40 "$FM_WORK/build.log" | cut -c1-500; echo "FAIL build"; exit 1; }; }
run_test() { BLOOD_TEST_TIMEOUT_MS=700000 BLOOD_NO_VERDICT_CACHE=1 blood test --release --db "$FM_WORK/db" "$1" -k "$2" >"$FM_WORK/test.log" 2>&1; }
