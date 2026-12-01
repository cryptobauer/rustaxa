## -------------------------------------------------------------------
## This Makefile contains some useful commands to help you develop and
## maintain your project. You can run `make help` to get a list of all
## available commands.
##
## Note that these commands assume one is inside the devcontainer.
## -------------------------------------------------------------------

# Default LLVM version (can be overridden with make LLVM_VERSION=<version>)
LLVM_VERSION?=19
BUILD_OUTPUT_DIR?=/build
CMAKE_BUILD_TYPE?=RelWithDebInfo
CMAKE_COMPILER_LAUNCHER?=sccache
CPP_INTERSECTION_PATHS?=
CPP_INTERSECTION_BASE?=upstream-main
CPP_INTERSECTION_HEAD?=main
CPP_INTERSECTION_UPSTREAM?=upstream-main
CPP_INTERSECTION_EXCLUDES?=':(exclude)rust/**' ':(exclude)doc/**' ':(exclude).devcontainer/**' ':(exclude).github/**' ':(exclude).gitignore' ':(exclude)Makefile' ':(exclude)AGENTS.md' ':(exclude)PLAN.md'
CPP_INTERSECTION_PATCH?=$(BUILD_OUTPUT_DIR)/cpp-reference-intersection.patch
RUST_MANIFEST?=rust/Cargo.toml
REWRITE_CONSENSUS_TESTS?=rust_consensus_tests rpc_test network_test
REWRITE_FINAL_CHAIN_TESTS?=rust_consensus_tests state_api_test rpc_test
FINAL_CHAIN_CPP_BUILD_ROOT?=/tmp/rustaxa-final-chain-pure-cpp
E02_PYTHON_TEST?=tests/test_concrete_root_recovery.py

define require_cmake_build
	@if [ ! -f "$(BUILD_OUTPUT_DIR)/CMakeCache.txt" ]; then \
		echo "Error: $(BUILD_OUTPUT_DIR) is not configured. Run 'make configure' first."; \
		exit 1; \
	fi
endef

define require_rustaxa_build
	$(call require_cmake_build)
	@if ! grep -qx 'RUSTAXA_ENABLE:BOOL=ON' "$(BUILD_OUTPUT_DIR)/CMakeCache.txt"; then \
		echo "Error: validation requires RUSTAXA_ENABLE=ON in $(BUILD_OUTPUT_DIR)."; \
		exit 1; \
	fi
endef

define run_rustaxa_tests
	$(call require_rustaxa_build)
	$(if $(strip $(1)),,$(error The test list is empty))
	@set -eu; for test in $(1); do \
		cmake --build "$(BUILD_OUTPUT_DIR)" --target "$$test" --parallel 12; \
		"$(BUILD_OUTPUT_DIR)/bin/$$test"; \
	done
endef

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

.PHONY: configure
configure: ## Configure the project locally.
	mkdir -p $(BUILD_OUTPUT_DIR)
	LLVM_VERSION=$(LLVM_VERSION) CMAKE_BUILD_TYPE=$(CMAKE_BUILD_TYPE) ./scripts/config.sh
	conan install . -s "build_type=Release" -s "&:build_type=$(CMAKE_BUILD_TYPE)" --profile:host=clang --profile:build=clang --build=missing --output-folder=$(BUILD_OUTPUT_DIR)
	cd $(BUILD_OUTPUT_DIR) && \
	cmake $(CURDIR) \
		-DCMAKE_BUILD_TYPE=$(CMAKE_BUILD_TYPE) \
		-DCMAKE_C_COMPILER_LAUNCHER=$(CMAKE_COMPILER_LAUNCHER) \
		-DCMAKE_CXX_COMPILER_LAUNCHER=$(CMAKE_COMPILER_LAUNCHER) \
		-DTARAXA_ENABLE_LTO=OFF \
		-DTARAXA_STATIC_BUILD=ON \
		-DTARAXA_GPERF=ON \
		-DRUSTAXA_ENABLE=ON \
		-DLLVM_VERSION=$(LLVM_VERSION)

.PHONY: build
build: ## Compile the project locally.
	@if [ ! -f $(BUILD_OUTPUT_DIR)/CMakeCache.txt ]; then \
		$(MAKE) configure; \
	fi
	cmake --build $(BUILD_OUTPUT_DIR) -j12 --target=taraxad
	cp $(BUILD_OUTPUT_DIR)/tests/CTestTestfile.cmake $(BUILD_OUTPUT_DIR)/bin/

.PHONY: clean
clean: ## Clean the build directory.
	@find "$(BUILD_OUTPUT_DIR)" -mindepth 1 -delete
	@find rust/target -mindepth 1 -delete

intersection_paths = $(if $(strip $(CPP_INTERSECTION_PATHS)),$(CPP_INTERSECTION_PATHS),. $(CPP_INTERSECTION_EXCLUDES))
intersection = python3 "$(dir $(abspath $(lastword $(MAKEFILE_LIST))))scripts/cpp_intersection.py"

.PHONY: cpp-intersection-patch
cpp-intersection-patch: ## Write the upstream-owned C++ patch for FROM..TO.
	$(intersection) patch "$(CPP_INTERSECTION_UPSTREAM)" "$(FROM)" "$(TO)" --output "$(CPP_INTERSECTION_PATCH)" -- $(intersection_paths)

.PHONY: cpp-reference-apply-intersection
cpp-reference-apply-intersection: ## Apply and stage the upstream-owned C++ patch for FROM..TO.
	$(intersection) apply "$(CPP_INTERSECTION_UPSTREAM)" "$(FROM)" "$(TO)" -- $(intersection_paths)

.PHONY: rust-update
rust-update: ## Update the Rust toolchain (works around overlayfs cross-device rename by reinstalling).
	rustup toolchain remove stable 2>/dev/null || true
	rustup toolchain install stable
	rustup default stable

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

.PHONY: rewrite-validate-fast
rewrite-validate-fast: ## Run fast Rust rewrite checks and whitespace validation.
	python3 scripts/test_storage_conformance_compare.py
	cargo fmt --manifest-path $(RUST_MANIFEST) --all --check
	cargo clippy --manifest-path $(RUST_MANIFEST) --workspace
	cargo test --manifest-path $(RUST_MANIFEST) --workspace
	cargo test --manifest-path $(RUST_MANIFEST) --locked -p rustaxa-config -p taraxad
	$(MAKE) rewrite-storage-boundary-guard
	$(MAKE) rewrite-bridge-inventory-guard
	git diff --check $(whitespace_paths)

.PHONY: rewrite-storage-boundary-guard
rewrite-storage-boundary-guard: ## Reject newly added Rust-mode C++ consensus storage routes.
	scripts/rewrite_storage_boundary_guard.sh --self-test
	scripts/rewrite_storage_boundary_guard.sh

.PHONY: rewrite-bridge-inventory-guard
rewrite-bridge-inventory-guard: ## Require bridge CXX handles to be documented in the audit.
	scripts/rewrite_bridge_inventory_guard.sh --self-test
	scripts/rewrite_bridge_inventory_guard.sh

.PHONY: rewrite-validate-storage
rewrite-validate-storage: ## Run Tier 2 Rust storage bridge tests.
	$(call run_rustaxa_tests,rust_storage_tests)

.PHONY: rewrite-validate-storage-conformance
rewrite-validate-storage-conformance: rewrite-validate-storage ## Run Tier 3 C++ vs Rust storage conformance validation.
	scripts/storage_conformance_diff.sh

.PHONY: rewrite-validate-consensus
rewrite-validate-consensus: rewrite-validate-fast ## Run Rust validation plus targeted consensus C++ tests.
	$(call run_rustaxa_tests,$(REWRITE_CONSENSUS_TESTS))

.PHONY: rewrite-validate-final-chain
rewrite-validate-final-chain: rewrite-validate-fast ## Run Rust validation, targeted FinalChain tests, and startup smoke.
	$(call run_rustaxa_tests,$(REWRITE_FINAL_CHAIN_TESTS))
	$(MAKE) rewrite-validate-smoke
	$(MAKE) rewrite-validate-startup

.PHONY: rewrite-validate-final-chain-parity
rewrite-validate-final-chain-parity: rewrite-validate-final-chain ## Run Tier 3 Rust vs pure-C++ FinalChain parity validation.
	scripts/final_chain_pure_cpp_parity.sh "$(FINAL_CHAIN_CPP_BUILD_ROOT)"

.PHONY: rewrite-validate-smoke
rewrite-validate-smoke: ## Build taraxad and check binary loading and CLI version output.
	$(call require_rustaxa_build)
	cmake --build "$(BUILD_OUTPUT_DIR)" --target taraxad --parallel 12
	"$(BUILD_OUTPUT_DIR)/bin/taraxad" --version >/dev/null

.PHONY: rewrite-validate-startup
rewrite-validate-startup: ## Open a qualified store and read the current head through App.
	$(call require_rustaxa_build)
	cmake --build "$(BUILD_OUTPUT_DIR)" --target rustaxa_offline_app_test --parallel 12
	sh tests/rust/run_offline_app.sh timeout -k 5s 60s "$(BUILD_OUTPUT_DIR)/bin/rustaxa_offline_app_test" --startup-head

.PHONY: rewrite-validate-e02
rewrite-validate-e02: rewrite-validate-final-chain-parity ## Run the concrete-root parity and full-node recovery gate.
	cd tests/py && ./run.sh --node_executable_path "$(BUILD_OUTPUT_DIR)/bin/taraxad" "$(E02_PYTHON_TEST)" -s --tb=short

.PHONY: cpp-intersection-list
cpp-intersection-list: ## List upstream-owned paths modified in the selected range.
	@$(intersection) list "$(CPP_INTERSECTION_UPSTREAM)" "$(CPP_INTERSECTION_BASE)" "$(CPP_INTERSECTION_HEAD)" -- $(intersection_paths)
