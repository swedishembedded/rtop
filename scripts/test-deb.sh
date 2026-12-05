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
# Checks a Debian package built by scripts/deb.sh: its control fields, that
# it installs exactly the files rtop ships, and that the binary it carries
# runs and reports the package's version.
#
# usage: scripts/test-deb.sh <rtop_VERSION_ARCH.deb> <VERSION> <DEB_ARCH>

set -euo pipefail
export LC_ALL=C

deb=${1:?deb file} version=${2:?version} arch=${3:?debian architecture}
fail() { echo "test-deb: $*" >&2; exit 1; }

field() { dpkg-deb --field "$deb" "$1"; }
[ "$(field Package)" = rtop ] || fail "Package is $(field Package)"
[ "$(field Version)" = "$version" ] || fail "Version is $(field Version), expected $version"
[ "$(field Architecture)" = "$arch" ] || fail "Architecture is $(field Architecture), expected $arch"
# The binary is static, so the package needs nothing from the system.
[ -z "$(field Depends)" ] || fail "a static binary needs no Depends: $(field Depends)"
[ -n "$(field Maintainer)" ] && [ -n "$(field Description)" ] || fail "Maintainer and Description are required"
[ "$(field Installed-Size)" -gt 0 ] || fail "Installed-Size is missing"

expected="./usr/bin/rtop
./usr/share/doc/rtop/README.md.gz
./usr/share/doc/rtop/changelog.gz
./usr/share/doc/rtop/copyright
./usr/share/man/man1/rtop.1.gz"
listing=$(dpkg-deb --contents "$deb")
files=$(awk '$1 !~ /^d/ { print $6 }' <<<"$listing" | sort)
[ "$files" = "$expected" ] || fail "contents differ:
$files
expected:
$expected"
[ -z "$(awk '$2 != "root/root"' <<<"$listing")" ] || fail "files must be owned by root"
grep -q '^-rwxr-xr-x .* ./usr/bin/rtop$' <<<"$listing" || fail "usr/bin/rtop must be 0755"

root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
dpkg-deb --extract "$deb" "$root"
# A package for another architecture is checked for everything but running.
if [ "$(dpkg --print-architecture)" = "$arch" ]; then
	[ "$("$root/usr/bin/rtop" --version)" = "rtop $version" ] || fail "rtop --version: $("$root/usr/bin/rtop" --version)"
else
	echo "test-deb: $arch binary not run on $(dpkg --print-architecture)"
fi
zcat "$root/usr/share/man/man1/rtop.1.gz" | grep -q '^\.TH' || fail "the man page is not a man page"
echo "test-deb: $deb is a valid rtop $version package for $arch"
