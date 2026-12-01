RUST_MANIFEST ?= rust/Cargo.toml

.PHONY: help
help:  ## Show this help.
	@awk 'BEGIN {FS = ":.*?## "} \
		/^[a-zA-Z0-9_-]+:.*?## / { \
			printf "  \033[1;36m%-20s\033[0m %s\n", $$1, $$2; \
			next; \
		} \
		/^##/ { \
			sub(/^##[ ]?/, ""); \
			print; \
		}' $(MAKEFILE_LIST)

.PHONY: build
build: ## Build the production Rust validator.
	cargo build --manifest-path $(RUST_MANIFEST) --locked --release --bin rustaxad

.PHONY: clean
clean: ## Remove Cargo build artifacts.
	cargo clean --manifest-path $(RUST_MANIFEST)

whitespace_paths = -- . ':(exclude,glob)AI.md' ':(exclude,glob)**/AI.md' ':(exclude,glob)AI.md/**' ':(exclude,glob)**/AI.md/**'

.PHONY: check-staged-whitespace
check-staged-whitespace: ## Check whitespace in the staged patch.
	git diff --cached --check $(whitespace_paths)

.PHONY: check-staged-file-size
check-staged-file-size: ## Check staged Rust workspace source blobs for the size limit.
	scripts/check-staged-file-size

.PHONY: audit-rust-file-size
audit-rust-file-size: ## Check all tracked Rust workspace source blobs for the size limit.
	scripts/check-staged-file-size --all

.PHONY: check rewrite-validate-fast
rewrite-validate-fast: check
check: ## Check formatting, lint the workspace and run its tests.
	cargo fmt --manifest-path $(RUST_MANIFEST) --all --check
	cargo clippy --manifest-path $(RUST_MANIFEST) --locked --workspace --all-targets
	cargo test --manifest-path $(RUST_MANIFEST) --locked --workspace --all-features
	git diff --check $(whitespace_paths)
