CARGO ?= cargo
XVFB ?= xvfb-run -a
PREFIX ?= /usr
DESTDIR ?=

.PHONY: build release test clippy fmt fmt-check self-check run install check

build:
	$(CARGO) build --locked

release:
	$(CARGO) build --release --locked

test:
	$(XVFB) $(CARGO) test --locked

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --all-targets --locked -- -D warnings

self-check:
	$(CARGO) run --locked -- --self-check

run:
	$(CARGO) run --locked

install: release
	install -Dm755 "target/release/luwe-settings" "$(DESTDIR)$(PREFIX)/bin/luwe-settings"
	install -Dm644 "packaging/applications/luwe-settings.desktop" \
		"$(DESTDIR)$(PREFIX)/share/applications/luwe-settings.desktop"

check: fmt-check clippy test build self-check
