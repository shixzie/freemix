# Sourced by data_NAME.sh from blood/: builds freemix-data-probe from the daemon's own sources.
. tools/e2e/lib.sh
build_probe() {
    tree="$FM_WORK/tree"
    mkdir -p "$tree/apps"
    cp -a pkgs package.lock workspace.blood "$tree/"
    cp -a .blood "$tree/.blood"
    cp -a apps/freemixd "$tree/apps/freemixd"
    cp -a tools/e2e/data_probe "$tree/apps/freemix-data-probe"
    PROBE="$FM_WORK/freemix-data-probe"
    (cd "$tree" && blood build --dev --db "$FM_BIN/../data-probe-db" freemix_data_probe.main -o "$PROBE") >"$FM_WORK/build.log" 2>&1 || {
        tail -40 "$FM_WORK/build.log"
        fail "freemix-data-probe did not build"
    }
}
