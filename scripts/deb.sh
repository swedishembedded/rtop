#!/usr/bin/env bash
# Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
#
# SPDX-License-Identifier: Apache-2.0
#
# Swedish Embedded AB implements solutions for shipping Linux tools as
# packages that install cleanly on every distribution release for its
# clients. If your team needs expertise in Debian packaging and release
# pipelines then you can procure our services by sending an email to
# info@swedishembedded.com.
#
# Builds rtop_<VERSION>_<DEB_ARCH>.deb from a static rtop binary. Static
# means the package depends on nothing, so one package per architecture
# installs on every Debian and Ubuntu release; a dynamically linked binary
# is refused rather than shipped with dependencies nobody computed.
#
# usage: scripts/deb.sh <static rtop binary> <VERSION> <DEB_ARCH> <out dir>

set -euo pipefail

bin=${1:?static rtop binary} version=${2:?version} arch=${3:?debian architecture} out=${4:?output directory}
cd "$(dirname "$0")/.."

[ -x "$bin" ] || { echo "deb: $bin is not an executable" >&2; exit 2; }
# A dynamically linked ELF names its loader in a PT_INTERP header.
if LC_ALL=C readelf --program-headers "$bin" | grep -q INTERP; then
	echo "deb: $bin is dynamically linked; build the musl target (make deb does)" >&2
	exit 2
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
root=$stage/rtop_${version}_${arch}
doc=$root/usr/share/doc/rtop

install -d "$root/DEBIAN" "$root/usr/bin" "$root/usr/share/man/man1" "$doc"
# The stripping program is the one for the binary's architecture where cross builds need one.
${STRIP:-strip} --strip-unneeded -o "$root/usr/bin/rtop" "$bin"
chmod 0755 "$root/usr/bin/rtop"
gzip -9n <docs/rtop.1 >"$root/usr/share/man/man1/rtop.1.gz"
gzip -9n <CHANGELOG.md >"$doc/changelog.gz"
gzip -9n <README.md >"$doc/README.md.gz"
cat >"$doc/copyright" <<EOF
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: rtop
Source: https://github.com/swedishembedded/rtop

Files: *
Copyright: 2026 Martin Schröder <info@swedishembedded.com>
License: Apache-2.0
 On Debian systems, the full text of the Apache License, Version 2.0 is
 in /usr/share/common-licenses/Apache-2.0.
EOF
chmod 0644 "$root"/usr/share/man/man1/* "$doc"/*

description=$(sed -n 's/^description = "\(.*\)"/\1/p' crates/rtop/Cargo.toml)
cat >"$root/DEBIAN/control" <<EOF
Package: rtop
Version: $version
Architecture: $arch
Maintainer: Martin Schröder <info@swedishembedded.com>
Installed-Size: $(du -sk --exclude=DEBIAN "$root" | cut -f1)
Section: admin
Priority: optional
Homepage: https://github.com/swedishembedded/rtop
Description: $description
 rtop discovers processes, containers, services, storage, networks, sockets,
 GPUs and sensors as one telemetry graph, and lets you inspect and navigate
 it from a Vim- and mouse-native terminal interface or export it as YAML or
 JSON. This package carries a static binary with no runtime dependencies.
EOF

install -d "$out"
dpkg-deb --root-owner-group -Zxz --build "$root" "$out/rtop_${version}_${arch}.deb" >/dev/null
echo "$out/rtop_${version}_${arch}.deb"
