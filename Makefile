# Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
#
# SPDX-License-Identifier: Apache-2.0
#
# Swedish Embedded AB implements solutions for reproducible Rust build,
# test and release pipelines for its clients. If your team needs expertise
# in release engineering then you can procure our services by sending an
# email to info@swedishembedded.com.

CARGO   ?= cargo
PREFIX  ?= $(HOME)/.local
DESTDIR ?=
BINDIR  := $(DESTDIR)$(PREFIX)/bin
MANDIR  := $(DESTDIR)$(PREFIX)/share/man/man1

NPROC := $(shell nproc 2>/dev/null || echo 4)
# Builds and tests take at most 80% of the CPUs (at least one).
ifndef JOBS
JOBS := $(shell n=$$(( $(NPROC) * 4 / 5 )); [ $$n -ge 1 ] && echo $$n || echo 1)
endif
CARGO_FLAGS ?= --jobs $(JOBS)
export CARGO_BUILD_JOBS ?= $(JOBS)

VERSION := $(shell sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -1)
TAG     := v$(VERSION)
ARCH    := $(shell uname -m)
DIST_NAME := rtop-$(VERSION)-$(ARCH)-linux
# Debian packages carry the static musl build: no dependencies, every release.
STATIC_TARGET ?= $(ARCH)-unknown-linux-musl
DEB_ARCH_x86_64 := amd64
DEB_ARCH_aarch64 := arm64
# Recursive, so only the deb targets fail on a machine with no mapping.
DEB_ARCH = $(or $(DEB_ARCH_$(ARCH)),$(error no Debian architecture for $(ARCH)))
DEB = dist/rtop_$(VERSION)_$(DEB_ARCH).deb
# Installing a package system-wide needs root; ask for it only when not root.
SUDO := $(if $(filter 0,$(shell id -u)),,sudo)
# Release bumps run these first; `make release/patch RELEASE_TESTS=` skips.
RELEASE_TESTS ?= check test test/leak

# A target is `make <concept>/<subconcept>/<action>`; `make help` prints
# every target from the `## ` doc lines below.

.DEFAULT_GOAL := build
.PHONY: generate generate/roadmap check/roadmap all build build/debug build/release install uninstall run run/stats \
	test test/unit test/e2e test/docker test/leak test/performance test/soak test/fuzz check check/arch check/arch/bless \
	check/complexity verify verify/complexity verify/mcdc verify/mcdc/conformance verify/mutation verify/equivalence verify/baseline verify/bless hooks hooks/install check/fmt check/clippy check/doc check/privacy check/audit \
	fmt shots package/dist build/static deb deb/install deb/test release release/patch release/minor release/major \
	_release clean help

##@ Build

## all - same as build
all: build

## build - default: build/debug
build: build/debug

## build/debug - debug build of every crate and the rtop binary
build/debug:
	$(CARGO) build $(CARGO_FLAGS)

## build/release - optimised release build (target/release/rtop)
build/release:
	$(CARGO) build --release --locked $(CARGO_FLAGS) -p rtop

## build/static - static (musl) release build for STATIC_TARGET (needs `rustup target add $(STATIC_TARGET)`)
build/static:
	$(CARGO) build --release --locked $(CARGO_FLAGS) --target $(STATIC_TARGET) -p rtop

## install - build/release, then install rtop into PREFIX/bin (default ~/.local/bin; honours DESTDIR)
install: build/release
	install -d "$(BINDIR)"
	install -m 0755 target/release/rtop "$(BINDIR)/rtop"
	@if [ -f docs/rtop.1 ]; then install -d "$(MANDIR)" && install -m 0644 docs/rtop.1 "$(MANDIR)/rtop.1"; fi
	@echo "installed $(BINDIR)/rtop $(VERSION)"

## uninstall - remove rtop from PREFIX/bin
uninstall:
	rm -f "$(BINDIR)/rtop" "$(MANDIR)/rtop.1"

## run - run the interactive TUI from this checkout (ARGS="..." passes flags)
run:
	$(CARGO) run $(CARGO_FLAGS) -p rtop -- $(ARGS)

## run/stats - print the telemetry graph as YAML
run/stats:
	$(CARGO) run $(CARGO_FLAGS) -p rtop -- --stats $(ARGS)

##@ Test

## test - default: test/unit and test/e2e
test: test/unit test/e2e

## test/unit - unit, property and UI snapshot tests of every crate
test/unit:
	$(CARGO) test $(CARGO_FLAGS) --workspace --lib --bins --examples

## test/e2e - CLI and PTY end-to-end tests (signals only test-owned child processes)
test/e2e:
	$(CARGO) test $(CARGO_FLAGS) --workspace --test '*'

## test/docker - against the local Docker daemon: observe, read the log of, manage and open a shell in disposable containers, volumes and Compose projects it creates and removes, also behind a denying authorization proxy (needs RTOP_TEST_IMAGE, default alpine:3.24, present locally; nothing is pulled)
RTOP_TEST_IMAGE ?= alpine:3.24
export RTOP_TEST_IMAGE
test/docker:
	@docker image inspect $(RTOP_TEST_IMAGE) >/dev/null 2>&1 || { \
		echo "test/docker: image $(RTOP_TEST_IMAGE) is not present and is never pulled by the tests;" >&2; \
		echo "  run 'docker pull $(RTOP_TEST_IMAGE)' first, or set RTOP_TEST_IMAGE to a local image with sh, sleep and nc (busybox)" >&2; \
		exit 1; }
	$(CARGO) test $(CARGO_FLAGS) -p rtop --test live_docker -- --ignored --nocapture
	$(CARGO) test $(CARGO_FLAGS) -p rtop --test pty -- --ignored --nocapture docker

## test/leak - live heap stays flat over thousands of UI cycles (release build, ~20 s)
test/leak:
	$(CARGO) test $(CARGO_FLAGS) --release -p rtop-tui --test leak -- --ignored --nocapture

## test/performance - performance and scale budgets (release build; see crates/rtop-tui/tests/performance.rs)
test/performance:
	$(CARGO) test $(CARGO_FLAGS) --release -p rtop-tui --test performance -- --nocapture --test-threads=1
	$(CARGO) test $(CARGO_FLAGS) --release -p rtop --test pty -- --nocapture --test-threads=1 budget

SOAK_SECONDS ?= 300
## test/soak - drive the real UI for SOAK_SECONDS; memory and CPU must stay flat (release build)
test/soak:
	SOAK_SECONDS=$(SOAK_SECONDS) $(CARGO) test $(CARGO_FLAGS) --release -p rtop --test pty -- --ignored --nocapture soak

FUZZ_SECONDS ?= 60
## test/fuzz - run every fuzz target for FUZZ_SECONDS each (needs nightly and cargo-fuzz)
test/fuzz:
	cd fuzz && for t in procfs process netlink filter export docker_http; do \
		cargo +nightly fuzz run $$t -- -max_total_time=$(FUZZ_SECONDS) -max_len=4096 || exit 1; \
	done

##@ Check

## check - every static gate: fmt, architecture, complexity, roadmap, clippy, rustdoc, privacy
check: check/fmt check/arch check/complexity check/roadmap check/clippy check/doc check/privacy

## check/fmt - verify formatting
check/fmt:
	$(CARGO) fmt --all --check

## check/arch - layers, restricted APIs, file sizes and duplicate code (architecture.toml)
check/arch:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- arch

## check/arch/bless - record the current sizes of the files over the limit (they may only shrink)
check/arch/bless:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- arch --bless

## check/complexity - per-function limits and per-crate structure may only shrink (verification.toml)
check/complexity:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify check

## check/roadmap - the roadmap index matches its ledgers
check/roadmap:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- roadmap --check

## check/clippy - clippy with warnings as errors
check/clippy:
	$(CARGO) clippy $(CARGO_FLAGS) --workspace --all-targets -- -D warnings

## check/doc - rustdoc with warnings as errors
check/doc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc $(CARGO_FLAGS) --workspace --no-deps

## check/privacy - fail if tracked files contain this machine's kernel release, host name, ids or login
check/privacy:
	scripts/check-privacy.sh

## check/audit - RustSec advisory scan of Cargo.lock (needs cargo-audit)
check/audit:
	$(CARGO) audit

## fmt - format all code
fmt:
	$(CARGO) fmt --all

## hooks - lists the hook targets; does nothing
hooks:
	@grep -E '^## hooks/' $(MAKEFILE_LIST) | sed 's/^## /  /'

## hooks/install - install the pre-commit hooks (once per clone; needs pre-commit)
hooks/install:
	pre-commit install

## generate - lists the generators; does nothing
generate:
	@grep -E '^## generate/' $(MAKEFILE_LIST) | sed 's/^## /  /'

## generate/roadmap - rewrite .agents/roadmap/index.md from the ledgers
generate/roadmap:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- roadmap

##@ Verify

## verify - lists the verification targets; does nothing
verify:
	@grep -E '^## verify/' $(MAKEFILE_LIST) | sed 's/^## /  /'

## verify/complexity - per-crate structure against the baseline, hotspots (with MC/DC after verify/mcdc); full report in target/verification/complexity.json
verify/complexity:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify complexity

## verify/mcdc - MC/DC of every decision under the test suite (CRATE=name: one crate's tests and decisions); report in target/verification/mcdc.json
verify/mcdc: verify/mcdc/conformance
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify mcdc $(if $(CRATE),-p $(CRATE))

## verify/mcdc/conformance - the MC/DC backend against constructs with known answers (verification/conformance)
verify/mcdc/conformance:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify mcdc conformance

## verify/equivalence - documents, CLI behaviour and every rendered screen of the demo machine against the baseline release (verification/equivalence.toml)
verify/equivalence:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify equivalence

MUTANTS_VERSION := 27.1.0
## verify/mutation - mutation testing (CRATE=name for one crate); every surviving mutant is a missing assertion or a justified entry in .cargo/mutants.toml
verify/mutation:
	@$(CARGO) mutants --version 2>/dev/null | grep -q "$(MUTANTS_VERSION)" || { echo "verify/mutation: needs cargo install --locked cargo-mutants --version $(MUTANTS_VERSION)" >&2; exit 2; }
	$(CARGO) mutants --no-shuffle --jobs 4 --output target/verification $(if $(CRATE),-p $(CRATE),--workspace)

BASELINE_REV ?= v1.4.0
## verify/baseline - measure BASELINE_REV (default v1.4.0) from a clean export into verification/baseline.json
verify/baseline:
	rm -rf target/verification/baseline-src && mkdir -p target/verification/baseline-src
	git archive $(BASELINE_REV) | tar -x -C target/verification/baseline-src
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify baseline target/verification/baseline-src $(BASELINE_REV)

## verify/bless - record the live structure in verification.toml; refuses growth unless GROW=1 (after review)
verify/bless:
	$(CARGO) run $(CARGO_FLAGS) --quiet -p xtask -- verify bless $(if $(GROW),--grow)

##@ Screenshots

## shots - render every screen at several sizes from a redacted demo system into target/shots/*.webp
shots:
	$(CARGO) run $(CARGO_FLAGS) -p rtop-tui --example screenshots -- target/shots
	scripts/shots.sh target/shots

##@ Release

## package/dist - release binary plus README, LICENSE and CHANGELOG as dist/<name>.tar.gz with .sha256
package/dist: build/release
	install -d target/dist-staging/$(DIST_NAME) dist
	install -m 0755 target/release/rtop target/dist-staging/$(DIST_NAME)/rtop
	install -m 0644 README.md LICENSE CHANGELOG.md target/dist-staging/$(DIST_NAME)/
	tar -C target/dist-staging -czf dist/$(DIST_NAME).tar.gz $(DIST_NAME)
	cd dist && sha256sum $(DIST_NAME).tar.gz > $(DIST_NAME).tar.gz.sha256
	@echo "dist/$(DIST_NAME).tar.gz"

## deb - build/static packaged as dist/rtop_VERSION_ARCH.deb (needs dpkg-deb)
deb: build/static
	scripts/deb.sh target/$(STATIC_TARGET)/release/rtop $(VERSION) $(DEB_ARCH) dist

## deb/test - deb, then check its fields, contents and that its binary runs
deb/test: deb
	scripts/test-deb.sh $(DEB) $(VERSION) $(DEB_ARCH)

## deb/install - deb/test, then install the package on this machine with dpkg (asks for sudo when not root)
deb/install: deb/test
	$(SUDO) dpkg -i $(DEB)

## release - lists the release targets; does nothing
release:
	@grep -E '^## release/' $(MAKEFILE_LIST) | sed 's/^## /  /'

## release/patch - run RELEASE_TESTS, bump x.y.Z with bump2version, date the CHANGELOG, commit and tag (local; push yourself)
release/patch: $(RELEASE_TESTS)
	@$(MAKE) --no-print-directory _release PART=patch

## release/minor - as release/patch for x.Y.0
release/minor: $(RELEASE_TESTS)
	@$(MAKE) --no-print-directory _release PART=minor

## release/major - as release/patch for X.0.0
release/major: $(RELEASE_TESTS)
	@$(MAKE) --no-print-directory _release PART=major

# bump2version owns the version (.bumpversion.cfg); the workspace entries
# of Cargo.lock and the dated CHANGELOG section go into the same release
# commit, which is tagged vX.Y.Z.
_release:
	@command -v bump2version >/dev/null || { echo "release: install bump2version (pip install bump2version)" >&2; exit 2; }
	@test -z "$$(git status --porcelain)" || { echo "release: working tree is not clean" >&2; exit 2; }
	@grep -q '^## \[Unreleased\]' CHANGELOG.md || { echo "release: CHANGELOG.md has no [Unreleased] section" >&2; exit 2; }
	bump2version --no-commit --no-tag $(PART)
	$(CARGO) update --workspace --offline --quiet
	@new=$$(sed -n 's/^current_version = //p' .bumpversion.cfg); \
	sed -i "0,/^## \[Unreleased\]/s//## [Unreleased]\n\n## [$$new] - $$(date +%F)/" CHANGELOG.md && \
	git add Cargo.toml Cargo.lock CHANGELOG.md .bumpversion.cfg && \
	git commit -q -m "chore: release v$$new" && \
	git tag -a "v$$new" -m "Release v$$new" && \
	echo "tagged v$$new; push with: git push origin main v$$new"

##@ Housekeeping

## clean - remove build artefacts (target/ and dist/)
clean:
	$(CARGO) clean
	rm -f dist/*.tar.gz dist/*.sha256 dist/*.deb

## help - list every target
help:
	@awk '/^##@/ { printf "\n%s\n", substr($$0, 5); next } /^## / { sub(/^## /, "  "); print }' $(MAKEFILE_LIST)
