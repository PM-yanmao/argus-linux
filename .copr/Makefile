outdir ?= .
REPO_ROOT := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
SPEC_SRC := $(REPO_ROOT)/packaging/linux/copr/argus-taskmanager.spec
BIN_SPEC := $(REPO_ROOT)/packaging/linux/argus.spec
CARGO_BIN := $(shell command -v cargo || echo "$(HOME)/.cargo/bin/cargo")

.PHONY: srpm

srpm:
	@set -euo pipefail; \
	if [ "$$(id -u)" -eq 0 ]; then \
		missing=""; \
		command -v cargo >/dev/null 2>&1 || missing="$$missing cargo"; \
		command -v rpmbuild >/dev/null 2>&1 || missing="$$missing rpm-build"; \
		command -v zstd >/dev/null 2>&1 || missing="$$missing zstd"; \
		command -v python3 >/dev/null 2>&1 || missing="$$missing python3"; \
		if [ -n "$$missing" ]; then \
			dnf install -y $$missing; \
		fi; \
	fi; \
	CARGO="$(CARGO_BIN)"; \
	if [ ! -x "$$CARGO" ]; then \
		CARGO="$$(command -v cargo)"; \
	fi; \
	VERSION="$$(python3 -c 'import re,sys; t=open(sys.argv[1],encoding="utf-8").read(); m=re.search(r"\[workspace\.package\][^[]*?\n\s*version\s*=\s*\"([^\"]+)\"",t); assert m; print(m.group(1))' "$(REPO_ROOT)/Cargo.toml")"; \
	RELEASE="$$(awk '/^Release:/ {print int($$2); exit}' "$(BIN_SPEC)")"; \
	test -n "$$VERSION" && test -n "$$RELEASE" && test "$$RELEASE" -gt 0; \
	OUTDIR="$(abspath $(outdir))"; \
	mkdir -p "$$OUTDIR"; \
	WORK="$$(mktemp -d)"; \
	trap 'rm -rf "$$WORK"' EXIT; \
	mkdir -p "$$WORK"/rpmbuild/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS} "$$WORK/src/argus-taskmanager-$$VERSION"; \
	tar -C "$(REPO_ROOT)" \
		--exclude='./.git' \
		--exclude='./target' \
		--exclude='./dist' \
		--exclude='./cargo-vendor' \
		--exclude='./.cargo/config.toml' \
		-cf - . | tar -xf - -C "$$WORK/src/argus-taskmanager-$$VERSION"; \
	tar -C "$$WORK/src" -czf "$$WORK/rpmbuild/SOURCES/argus-taskmanager-$$VERSION.tar.gz" "argus-taskmanager-$$VERSION"; \
	"$$CARGO" vendor --locked --manifest-path "$(REPO_ROOT)/Cargo.toml" "$$WORK/cargo-vendor" >/dev/null; \
	tar -C "$$WORK" --zstd -cf "$$WORK/rpmbuild/SOURCES/argus-taskmanager-$$VERSION-vendor.tar.zst" cargo-vendor; \
	sed -e "s/^Version:.*/Version:        $$VERSION/" \
	    -e "s/^Release:.*/Release:        $$RELEASE%{?dist}/" \
	    "$(SPEC_SRC)" > "$$WORK/rpmbuild/SPECS/argus-taskmanager.spec"; \
	rpmbuild -bs \
		--define "_topdir $$WORK/rpmbuild" \
		"$$WORK/rpmbuild/SPECS/argus-taskmanager.spec"; \
	cp -f "$$WORK"/rpmbuild/SRPMS/*.src.rpm "$$OUTDIR/"; \
	ls -lh "$$OUTDIR"/*.src.rpm
