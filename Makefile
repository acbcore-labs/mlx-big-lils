PATH := /opt/homebrew/bin:/usr/local/bin:$(PATH)
SWARM_DIR := mlx-swarm
SWARM_BIN := $(SWARM_DIR)/target/release/mlx-swarm
VENV_PY := mlx-2b-bench/.venv/bin/python

.PHONY: help build test clippy fmt doctor serve-today serve-2b serve-wifi-9b serve-wifi-12b bench-offline clean

help:
	@echo "mlx-big-lils — Local Apple Silicon MLX Coding Swarm"
	@echo ""
	@echo "  make build           Build release mlx-swarm binary (0 bytes network)"
	@echo "  make test            Run unit + end-to-end C++ mock-server integration tests"
	@echo "  make clippy          Run strict clippy lints (-D warnings)"
	@echo "  make fmt             Format Rust code with rustfmt"
	@echo "  make doctor          Run zero-download hardware, toolchain & cache check"
	@echo "  make serve-today     Start 2-tier cached servers (gemma-4-e2b :8080 + Qwen3.5-2B :8081)"
	@echo "  make serve-2b        Start ultra-light single-tier Qwen3.5-2B on :8080"
	@echo "  make serve-wifi-9b   Start Qwen3.5-9B (:8080) + Qwen3.5-2B (:8081) [after WiFi pull]"
	@echo "  make serve-wifi-12b  Start Gemma 4 12B (:8080) + Qwen3.5-2B (:8081) [after WiFi pull]"
	@echo "  make bench-offline   Run Rust + C++23 compile-verified benchmark on cached models"
	@echo "  make daemon          Start warm Unix-socket daemon (/tmp/mlx-swarm.sock)"
	@echo "  make stats           Show SQLite head-to-head model comparison table"
	@echo "  make audit           Show chronological per-agent custody audit trail"
	@echo "  make notes           List persistent institutional repo lessons"

build:
	cd $(SWARM_DIR) && cargo build --release --offline

test:
	cd $(SWARM_DIR) && cargo test --offline

clippy:
	cd $(SWARM_DIR) && cargo clippy --all-targets --offline -- -D warnings

fmt:
	cd $(SWARM_DIR) && cargo fmt

doctor:
	@./scripts/doctor.sh

daemon: build
	@$(SWARM_BIN) daemon --repo .

stats: build
	@$(SWARM_BIN) stats --repo .

audit: build
	@$(SWARM_BIN) audit --repo .

notes: build
	@$(SWARM_BIN) notes --repo .

serve-today:
	@./scripts/start_servers.sh today

serve-2b:
	@./scripts/start_servers.sh single-2b

serve-wifi-9b:
	@./scripts/start_servers.sh wifi-9b

serve-wifi-12b:
	@./scripts/start_servers.sh wifi-12b

bench-offline:
	HF_HUB_OFFLINE=1 $(VENV_PY) scripts/bench_suite.py

clean:
	cd $(SWARM_DIR) && cargo clean
