# The job container of every build, test and timing machine. Built by build.sh; see CHANGELOG.md before changing a line.
FROM debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
ARG SNAPSHOT=20261224T000000Z
# A tree that pins another Blood is an error: without the last one `blood` would download that version by itself.
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 BLOOD_TOOLCHAIN_AUTO=0

# Every package comes from one day of the Debian archive, so a rebuild gets the same versions.
RUN rm -f /etc/apt/sources.list.d/* \
 && printf 'deb http://snapshot.debian.org/archive/debian/%s trixie main\ndeb http://snapshot.debian.org/archive/debian/%s trixie-updates main\ndeb http://snapshot.debian.org/archive/debian-security/%s trixie-security main\n' $SNAPSHOT $SNAPSHOT $SNAPSHOT >/etc/apt/sources.list \
 && printf 'Acquire::Check-Valid-Until "false";\nAcquire::Retries "8";\n' >/etc/apt/apt.conf.d/90snapshot \
 && printf '#!/bin/sh\nexit 101\n' >/usr/sbin/policy-rc.d && chmod 755 /usr/sbin/policy-rc.d
RUN apt-get update -q && apt-get install -y -q --no-install-recommends python3 ca-certificates
COPY packages.txt debs.py /opt/fm/
RUN set -eu; want=$(sed 's/#.*//' /opt/fm/packages.txt); \
    apt-get install --print-uris -qq --no-install-recommends $want >/tmp/uris; python3 /opt/fm/debs.py </tmp/uris; rm /tmp/uris; \
    apt-get install -y -q --no-install-recommends $want >/tmp/apt.log 2>&1 || { tail -40 /tmp/apt.log; exit 1; }; rm /tmp/apt.log \
 && rm -rf /var/cache/apt/archives/*.deb && dpkg-query -W -f '${Package}\t${Architecture}\t${Version}\n' | sort >/opt/fm/packages.lock

# Blood and bandage: release assets, by checksum.
RUN set -eu; cd /tmp; \
    curl -fsSL --retry 5 -o blood.tgz https://github.com/anomalyco/blood/releases/download/v0.0.23/blood-0.0.23-linux-x86_64.tar.gz; \
    echo "22bc7b4896607dfc0d69dab91db54416b94367b81646e77d12054f682866ec9a  blood.tgz" | sha256sum -c -; \
    mkdir -p /root/.blood/toolchains/v0.0.23 /root/.blood/bin /root/fm/bin; \
    tar xzf blood.tgz --no-same-owner -C /root/.blood/toolchains/v0.0.23; \
    ln -s toolchains/v0.0.23 /root/.blood/default; \
    ln -s ../default/blood /root/.blood/bin/blood; ln -s ../default/blood-dev /root/.blood/bin/blood-dev; \
    curl -fsSL --retry 5 -o bandage.tgz https://github.com/anveld-dev/bandage/releases/download/v0.1.0/bandage-linux-x86_64.tar.gz; \
    echo "6e3ced5c453a59a0716a24108e5bd47bfafc7e3ab083a3d884ad153323651270  bandage.tgz" | sha256sum -c -; \
    tar xzf bandage.tgz --no-same-owner -C /root/fm/bin bandage; rm blood.tgz bandage.tgz; \
    /root/.blood/bin/blood --version; /root/fm/bin/bandage --version

# Python packages that scripts ask pip for: pip finds these files and nothing else.
# The versions are those of wheels.lock, also of the packages that these need in turn. For newer ones: empty that file, build, compare.
COPY wheels.txt wheels.lock otio_requirements.txt /opt/fm/
RUN export SOURCE_DATE_EPOCH=1766534400; sed -nE 's/^[0-9a-f]{64} +([A-Za-z0-9_.]+)-([0-9][^-]*)-.*/\1==\2/p' /opt/fm/wheels.lock >/tmp/versions; python3 -m pip wheel -q --no-cache-dir -w /opt/fm/wheels -c /tmp/versions -r /opt/fm/wheels.txt \
 && python3 -m pip download -q --no-cache-dir --only-binary :all: --require-hashes -d /opt/fm/wheels -r /opt/fm/otio_requirements.txt \
 && printf '[global]\nno-index = true\nfind-links = /opt/fm/wheels\ndisable-pip-version-check = true\n' >/etc/pip.conf \
 && (cd /opt/fm/wheels && sha256sum *) | sort -k2 >/opt/fm/wheels.lock

# The packages that package.lock names, stored under the checksum of that lock file. A slot gets a copy in its own cache folder (v1/pkgs), so
# nothing is fetched while jobs run. The lock file is judged against every package.blood, so those are here too. All of the folder is kept, the hidden entries too:
# `pkg fetch` can do without them, `check` and `build` cannot.
COPY lock/ /tmp/lock/
RUN set -eu; cd /tmp/lock; BLOOD_CACHE_DIR=/tmp/cache /root/.blood/bin/blood pkg fetch; n=$(sha256sum package.lock | cut -d' ' -f1); \
    mkdir -p /opt/fm/deps/$n; cp -a /tmp/cache/v1/pkgs /opt/fm/deps/$n/; cd /; rm -rf /tmp/lock /tmp/cache

COPY jobserver.py serve.sh selftest.sh needs.py /opt/fm/
COPY apt-get /usr/local/sbin/apt-get
ARG IMAGE_ID
RUN chmod 755 /opt/fm/*.sh /usr/local/sbin/apt-get; echo "${IMAGE_ID:?}" >/opt/fm/image-id
CMD ["sleep", "infinity"]
