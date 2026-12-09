.PHONY: help build install run test clean build-all release fmt vet lint deps upgrade-deps
CARGO ?= $(if $(shell command -v cargo),cargo,$(HOME)/.cargo/bin/cargo)
CARGO_TARGET_DIR ?= target
export CARGO_TARGET_DIR
EXE := $(if $(filter Windows_NT,$(OS)),.exe)
TARGETS := x86_64-unknown-linux-musl aarch64-unknown-linux-musl x86_64-apple-darwin aarch64-apple-darwin x86_64-pc-windows-msvc aarch64-pc-windows-msvc

help: ## Show the available targets
	@awk 'BEGIN {FS = ":.*?## "} /^[a-zA-Z_-]+:.*?## / {printf "  %-15s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

build: ## Build a release binary in the project root
	$(CARGO) build --release --locked
	install -m 755 "$(CARGO_TARGET_DIR)/release/dusty$(EXE)" dusty$(EXE)

install: ## Install dusty into Cargo's bin directory
	$(CARGO) install --locked --path .

run: ## Run Dusty in the current directory
	$(CARGO) run --locked

test: ## Run the test suite
	$(CARGO) test --locked

fmt: ## Format the Rust source
	$(CARGO) fmt --all

vet: ## Check all targets with Clippy
	$(CARGO) clippy --locked --all-targets -- -D warnings

lint: vet ## Check formatting and run Clippy
	$(CARGO) fmt --all -- --check

deps: ## Download the locked dependencies
	$(CARGO) fetch --locked

upgrade-deps: ## Update the locked dependencies
	$(CARGO) update

build-all: ## Build release binaries for TARGETS (requires each target's linker and SDK)
	@mkdir -p dist
	@set -e; for target in $(TARGETS); do \
		$(CARGO) build --locked --release --target "$$target"; \
		case "$$target" in aarch64-*) arch=arm64 ;; x86_64-*) arch=amd64 ;; *) arch=$${target%%-*} ;; esac; \
		case "$$target" in *windows*) os=windows; exe=.exe ;; *darwin*) os=darwin; exe= ;; *linux*) os=linux; exe= ;; *) os=$$target; exe= ;; esac; \
		install -m 755 "$(CARGO_TARGET_DIR)/$$target/release/dusty$$exe" "dist/dusty-$$os-$$arch$$exe"; \
	done

clean: ## Remove build output
	$(CARGO) clean
	rm -f dusty dusty.exe
	rm -rf dist/

release: test ## Tag and push a release (make release VERSION=vX.Y.Z)
ifndef VERSION
	$(error VERSION is required, e.g. make release VERSION=v0.8.0)
endif
	git tag -a "$(VERSION)" -m "Release $(VERSION)"
	git push origin "$(VERSION)"
