# Development tasks. CI runs the same targets (.github/workflows/build.yml).
#
#   make install (or make i)  install dependencies: the UI's npm packages, Rust crates
#   make test                 every check in STACK.md: UI tests, fmt, clippy, Rust tests
#   make up                   local development: the server and the UI with live reload
#   make build                release binaries, cross-compiled (needs `make tools` once)
#
#   make tools                cross-compiling tools: Rust targets, cargo-zigbuild, zig
#   make dist                 make build, then one archive per target in target/dist/
#   make test-setup           setup.sh for real, as root under systemd: it installs and
#                             uninstalls the service (CI, or a machine you can throw away)

# What `make build` compiles: the gateway (Raspberry Pi, 32-bit and 64-bit) and x86-64 Linux.
# One of them: make build TARGETS=aarch64-unknown-linux-musl
TARGETS ?= arm-unknown-linux-musleabihf aarch64-unknown-linux-musl x86_64-unknown-linux-musl

# `make up`: a database of its own in the git-ignored scratch space, and the address
# the UI's dev server proxies to (ui/vite.config.ts).
DEV_DATA ?= .tmp/dev-data
DEV_LISTEN ?= 127.0.0.1:8443
DEV_UI_PORT ?= 5173
DEV_FLAGS = --data-dir $(DEV_DATA) --listen $(DEV_LISTEN)
BINARY = ./target/debug/lan-c0d3r
# `make test-setup`: the two test releases it installs, one after the other, and sudo
# unless this is root already.
SETUP_TEST = target/setup-test/releases
SUDO = $(shell test "$$(id -u)" = 0 || echo sudo)

.PHONY: install i ui test test-setup up tools build dist

install:
	npm --prefix ui ci
	cargo fetch --locked

i: install

# The UI build that build.rs embeds in the binary.
ui:
	npm --prefix ui run build

# Without a UI build, build.rs embeds a placeholder page: refuse that here.
test build: export LAN_C0D3R_REQUIRE_UI = 1

test: ui
	sh scripts/test-landing.sh
	sh scripts/test-targets.sh
	sh scripts/test-updates.sh
	npm --prefix ui test
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked
	@if command -v shellcheck >/dev/null 2>&1; then \
		shellcheck setup.sh scripts/*.sh; \
	else \
		echo "shellcheck is not installed: setup.sh and scripts/*.sh not checked"; \
	fi

test-setup: ui
	scripts/test-releases.sh $(SETUP_TEST)
	$(SUDO) scripts/test-setup.sh $(SETUP_TEST)

# The server on https://$(DEV_LISTEN), and Vite on http://localhost:$(DEV_UI_PORT),
# which proxies /api to it. Until TOTP is set up, it makes a setup link and Vite opens
# it in the browser (no need to run setup-url by hand). Ctrl-C stops both.
up: ui
	cargo build
	@setup=$$($(BINARY) setup-url $(DEV_FLAGS) 2>/dev/null \
		| sed -n 's|^ *https://[^/]*\(/#/setup/[0-9a-fA-F]\{64\}\)$$|\1|p' | head -n 1); \
	if [ -n "$$setup" ]; then \
		echo "First run: opening http://localhost:$(DEV_UI_PORT)$$setup to set up the authenticator"; \
		open="--open $$setup"; \
	else \
		echo "UI with live reload: http://localhost:$(DEV_UI_PORT)"; \
		open=; \
	fi; \
	trap 'kill $$server $$vite 2>/dev/null' EXIT INT TERM; \
	$(BINARY) serve $(DEV_FLAGS) & server=$$!; \
	(cd ui && exec ./node_modules/.bin/vite --port $(DEV_UI_PORT) --strictPort $$open) & vite=$$!; \
	wait

tools:
	rustup target add $(TARGETS)
	cargo install cargo-zigbuild --locked
	@command -v zig >/dev/null 2>&1 || python3 -c 'import ziglang' 2>/dev/null || python3 -m pip install ziglang

build: ui
	@for target in $(TARGETS); do \
		echo "cargo zigbuild --release --locked --target $$target"; \
		cargo zigbuild --release --locked --target $$target || exit 1; \
	done

# Keep archive names in sync with setup.sh and the build matrix.
dist: build
	@mkdir -p target/dist
	@for target in $(TARGETS); do \
		case $$target in \
			arm-unknown-linux-musleabihf) name=linux-arm32 ;; \
			aarch64-*-linux-*) name=linux-arm64 ;; \
			x86_64-*-linux-*) name=linux-amd64 ;; \
			*) echo "no archive name for $$target" >&2; exit 1 ;; \
		esac; \
		tar -C target/$$target/release -czf target/dist/lan-c0d3r-$$name.tar.gz lan-c0d3r || exit 1; \
		echo "target/dist/lan-c0d3r-$$name.tar.gz"; \
	done
