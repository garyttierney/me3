.PHONY: all clean dist-linux dist-windows
.DELETE_ON_ERROR:
.ONESHELL:
SHELL := /bin/bash
.SHELLFLAGS := -eu -o pipefail -c

CARGO_HOME ?= ${HOME}/.cargo
RUSTUP_HOME ?= ${HOME}/.rustup

PROFILE ?= release
CARGOFLAGS ?= --features=sentry --profile $(PROFILE)
DESTDIR ?= out
SOURCE_DATE_EPOCH ?= $(shell git log -1 --format=%ct)
COMMIT ?= $(shell git rev-parse --verify HEAD)
RUSTFLAGS ?=

linux_target_triple = x86_64-unknown-linux-musl
linux_tarball_path := $(abspath $(DESTDIR)/me3-linux-amd64.tar.gz)
windows_target_triple = x86_64-pc-windows-msvc
windows_zip_path := $(abspath $(DESTDIR)/me3-windows-amd64.zip)

license_files=LICENSE-MIT LICENSE-APACHE
windows_binaries=$(addprefix $(DESTDIR)/,me3.exe me3_mod_host.dll me3-launcher.exe)

game_profiles := darksouls3 sekiro eldenring armoredcore6 nightreign

all: $(DESTDIR)/me3-windows-amd64.zip $(DESTDIR)/me3-linux-amd64.tar.gz $(DESTDIR)/me3_installer.exe
clean:
	rm -Rf $(DESTDIR)

cargo_build = SOURCE_DATE_EPOCH=$(SOURCE_DATE_EPOCH) \
		BUILD_COMMIT_ID=$(COMMIT) \
		RUSTC_BOOTSTRAP=1 \
		RUSTC_WRAPPER=support/rustc.wrapper \
		cargo build --locked $(CARGOFLAGS) \
		-v \
		--target $(1) \
		-Z unstable-options --artifact-dir=$(DESTDIR)/ \
		$(addprefix -p ,$(2))

$(DESTDIR)/vendor.tar.zstd: Cargo.lock
	cargo vendor-filterer \
		--format=tar.zstd \
		$@

$(DESTDIR)/CHANGELOG.pdf: CHANGELOG.md
	mkdir -p $(DESTDIR)
	pandoc -t html --pdf-engine=weasyprint $< -o $@

$(DESTDIR)/me3 $(DESTDIR)/me3.debug:
	$(call cargo_build,$(linux_target_triple),me3-cli)
	objcopy --only-keep-debug out/me3 out/me3.debug
	objcopy --strip-debug out/me3
	objcopy --add-gnu-debuglink=out/me3.debug out/me3

$(windows_binaries) &:
	$(call cargo_build,$(windows_target_triple),me3-cli me3-launcher me3-mod-host)

$(DESTDIR)/me3_installer.exe: $(windows_binaries) $(DESTDIR)/CHANGELOG.pdf
	makensis -DTARGET_DIR=$(shell dirname $<)/ installer.nsi -X"OutFile $@"

$(DESTDIR)/me3-windows-amd64.zip: dist-windows
	cd "$(DESTDIR)/dist-windows"
	zip -r "$(windows_zip_path)" ./*

$(DESTDIR)/me3-linux-amd64.tar.gz: dist-linux
	cd "$(DESTDIR)/dist-linux"
	tar --mtime="@$(SOURCE_DATE_EPOCH)" --sort=name --owner=0 --group=0 --numeric-owner -czv -f "$(linux_tarball_path)" ./*

dist-windows: $(windows_binaries) $(DESTDIR)/CHANGELOG.pdf
	install -D -t "$(DESTDIR)/dist-windows/bin" $(windows_binaries)
	install -Dm 0755 -t "$(DESTDIR)/dist-windows" \
		$(DESTDIR)/CHANGELOG.pdf \
		$(license_files)
	
	for game in $(game_profiles); do \
		install -d "$(DESTDIR)/dist-windows/$$game-mods"; \
		sed "s/__GAME__/$$game/g" distribution/windows/launch-game-mods.bat.template \
			| install -Dm 0755 /dev/stdin "$(DESTDIR)/dist-windows/launch-$$game-mods.bat"; \
		sed "s/__GAME__/$$game/g" distribution/cross-platform/game-default.me3.template \
			| install -Dm 0755 /dev/stdin "$(DESTDIR)/dist-windows/$$game-default.me3"; \
	done

dist-linux: $(windows_binaries) $(DESTDIR)/me3 $(DESTDIR)/CHANGELOG.pdf
	install -Dm 0755 -t "$(DESTDIR)/dist-linux/bin" $(DESTDIR)/me3
	install -Dm 0755 -t "$(DESTDIR)/dist-linux/bin/win64" $(windows_binaries)
	install -Dm 0755 -t "$(DESTDIR)/dist-linux" \
		$(DESTDIR)/CHANGELOG.pdf \
		$(license_files)
	
	install -Dm 0644 -t "$(DESTDIR)/dist-linux/dist" \
		distribution/linux/dist/me3-launch.desktop \
		distribution/linux/dist/me3.xml \
		distribution/cross-platform/dist/me3.png \
		distribution/cross-platform/dist/me3.ico
	
	sed "s/__GAME_PROFILES__/$(game_profiles)/g" distribution/linux/install-user.sh.template \
		| install -Dm 0755 /dev/stdin "$(DESTDIR)/dist-linux/install-user.sh"
	
	for game in $(game_profiles); do \
		install -d "$(DESTDIR)/dist-linux/$$game-mods"; \
		sed "s/__GAME__/$$game/g" distribution/linux/launch-game-mods.sh.template \
			| install -Dm 0755 /dev/stdin "$(DESTDIR)/dist-linux/launch-$$game-mods.sh"; \
		sed "s/__GAME__/$$game/g" distribution/cross-platform/game-default.me3.template \
			| install -Dm 0755 /dev/stdin "$(DESTDIR)/dist-linux/$$game-default.me3"; \
	done
