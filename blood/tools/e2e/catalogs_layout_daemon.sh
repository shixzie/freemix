#!/bin/sh
# catalogs_layout.sh against the real freemixd with --locale-dir. FM_WEB_SERVER=daemon-tls serves it over HTTPS.
FM_WEB_SERVER="${FM_WEB_SERVER:-daemon}" FM_WEB_RUNS="${FM_WEB_RUNS:-3}" exec sh tools/e2e/catalogs_layout.sh
