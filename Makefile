SHELL := /bin/bash
.SHELLFLAGS := -euo pipefail -c

SERVER_PORT ?= 7878
INSTALL_DIR ?= /usr/local/bin

.PHONY: stop check build install install-agents install-agent install-all prepare

AGENT_ARG := $(word 2,$(MAKECMDGOALS))
AGENT_NAME := $(if $(name),$(name),$(if $(filter-out install-agent,$(AGENT_ARG)),$(AGENT_ARG),))

# 0. Helper: creates agents/ dir and copies /crates/agent as a stub to satisfy workspace glob
prepare:
	@mkdir -p agents
	@if [ ! "$$(ls -A agents 2>/dev/null)" ]; then \
		cp -r crates/agent agents/; \
	fi

# 1. Stopping processes on a port
stop:
	@printf "\n\033[1mStopping running services\033[0m\n"
	@if command -v fuser >/dev/null 2>&1; then \
		if [[ -w "$(INSTALL_DIR)" ]]; then \
			fuser -k -9 "$(SERVER_PORT)/tcp" >/dev/null 2>&1 || true; \
		else \
			sudo fuser -k -9 "$(SERVER_PORT)/tcp" >/dev/null 2>&1 || true; \
		fi; \
	elif command -v lsof >/dev/null 2>&1; then \
		PIDS=$$(lsof -t -i:"$(SERVER_PORT)" 2>/dev/null || true); \
		if [[ -n "$$PIDS" ]]; then \
			if [[ -w "$(INSTALL_DIR)" ]]; then \
				kill -9 $$PIDS >/dev/null 2>&1 || true; \
			else \
				sudo kill -9 $$PIDS >/dev/null 2>&1 || true; \
			fi; \
		fi; \
	fi
	@printf "  \033[32m✓\033[0m Port $(SERVER_PORT) cleared\n"

# 2. Verification of requirements
check: prepare
	@printf "\n\033[1mChecking requirements\033[0m\n"
	@command -v cargo >/dev/null 2>&1 || { echo "  ✗ cargo is not installed" >&2; exit 1; }
	@command -v jq >/dev/null 2>&1    || { echo "  ✗ jq is not installed" >&2; exit 1; }
	@[[ -f Cargo.toml ]]              || { echo "  ✗ Cargo.toml not found" >&2; exit 1; }
	@printf "  \033[32m✓\033[0m Environment ready\n"

# 3. Building kernel/non-agent crates with Cargo
build: check
	@printf "\n\033[1mBuilding kernel binaries\033[0m\n"
	@METADATA="$$(cargo metadata --format-version=1 --no-deps)"; \
	ROOT_DIR="$$(jq -r '.workspace_root' <<< "$$METADATA")"; \
	EXCLUDED_PKGS=$$(jq -r --arg root "$$ROOT_DIR" '.packages[] | select((.manifest_path | ltrimstr($$root + "/")) | startswith("agents/")) | .name' <<< "$$METADATA"); \
	EXCLUDE_ARGS=(); \
	for pkg in $$EXCLUDED_PKGS; do \
		EXCLUDE_ARGS+=(--exclude "$$pkg"); \
	done; \
	cargo build --release --workspace "$${EXCLUDE_ARGS[@]}"
	@printf "  \033[32m✓\033[0m Compilation completed\n"

# 4. Installing kernel in system
install: stop build
	@printf "\n\033[1mInstalling binaries\033[0m\n"
	@if [[ -w "$(INSTALL_DIR)" ]]; then \
		INSTALL_CMD="install"; \
	else \
		INSTALL_CMD="sudo install"; \
	fi; \
	METADATA="$$(cargo metadata --format-version=1 --no-deps)"; \
	ROOT_DIR="$$(jq -r '.workspace_root' <<< "$$METADATA")"; \
	BINARIES=$$(jq -r --arg root "$$ROOT_DIR" ' \
		.packages[] \
		| select(((.manifest_path | ltrimstr($$root + "/")) | startswith("agents/")) | not) \
		| .targets[] \
		| select(.kind | any(. == "bin")) \
		| .name' <<< "$$METADATA"); \
	for bin in $$BINARIES; do \
		src="target/release/$$bin"; \
		if [[ -f "$$src" ]]; then \
			$$INSTALL_CMD -m 755 "$$src" "$(INSTALL_DIR)/$$bin"; \
			printf "  \033[32m✓\033[0m Installed $$bin -> $(INSTALL_DIR)/$$bin\n"; \
		else \
			echo "  ✗ Binary missing: $$src" >&2; \
			exit 1; \
		fi; \
	done
	@printf "\033[1;32mCompleted\033[0m Installation finished\n"
	@printf "\n───────────────────────────────────────────────────────\n"
	@osy server start

# 5. Installing agent by name
install-agent: prepare
	@if [[ -z "$(AGENT_NAME)" ]]; then \
		echo "  ✗ Error: Agent name is required. Use: make install-agent <agent_name>" >&2; \
		exit 1; \
	fi; \
	if [[ ! -d "agents/$(AGENT_NAME)" ]]; then \
		echo "  ✗ Agent directory agents/$(AGENT_NAME) not found" >&2; \
		exit 1; \
	fi; \
	if [[ -w "$(INSTALL_DIR)" ]]; then \
		INSTALL_CMD="install"; \
	else \
		INSTALL_CMD="sudo install"; \
	fi; \
	printf "\n\033[1mBuilding agent: $(AGENT_NAME)\033[0m\n"; \
	cargo build --release --manifest-path agents/$(AGENT_NAME)/Cargo.toml; \
	METADATA="$$(cargo metadata --format-version=1 --no-deps --manifest-path agents/$(AGENT_NAME)/Cargo.toml)"; \
	PACKAGE_NAME=$$(jq -r '.workspace_members[]' <<< "$$METADATA" | while read -r id; do \
		pkg_dir=$$(jq -r --arg id "$$id" '.packages[] | select(.id == $$id) | .manifest_path' <<< "$$METADATA" | xargs dirname); \
		if [[ "$$pkg_dir" == *"agents/$(AGENT_NAME)" ]]; then \
			jq -r --arg id "$$id" '.packages[] | select(.id == $$id) | .name' <<< "$$METADATA"; \
			break; \
		fi; \
	done); \
	if [[ -z "$$PACKAGE_NAME" ]]; then \
		PACKAGE_NAME="$(AGENT_NAME)"; \
	fi; \
	BINARIES=$$(jq -r --arg pkg "$$PACKAGE_NAME" '.packages[] | select(.name == $$pkg) | .targets[] | select(.kind | any(. == "bin")) | .name' <<< "$$METADATA"); \
	for bin in $$BINARIES; do \
		src="target/release/$$bin"; \
		if [[ -f "$$src" ]]; then \
			$$INSTALL_CMD -m 755 "$$src" "$(INSTALL_DIR)/$$bin"; \
			printf "  \033[32m✓\033[0m Hot-updated binary $$bin -> $(INSTALL_DIR)/$$bin\n"; \
		else \
			echo "  ✗ Binary missing: $$src" >&2; \
			exit 1; \
		fi; \
	done;

# 6. Installing all agents
install-agents: prepare
	@agents_list=(); \
	for d in agents/*/; do \
		[[ -d "$$d" ]] || continue; \
		aname=$$(basename "$$d"); \
		[[ "$$aname" == "stub" ]] && continue; \
		agents_list+=("$$aname"); \
	done; \
	if [[ $${#agents_list[@]} -eq 0 ]]; then \
		echo "  ℹ No real agents found in agents/ (stub ignored)" >&2; \
		exit 0; \
	fi; \
	for ag in "$${agents_list[@]}"; do \
		$(MAKE) install-agent name=$$ag || exit 1; \
	done
	@printf "\n───────────────────────────────────────────────────────\n"
	@osy refresh

# 7. Installing kernel & all agents
install-all: install install-agents

ifneq ($(AGENT_NAME),)
$(AGENT_NAME):
	@:
endif
