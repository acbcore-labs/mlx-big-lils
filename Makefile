PATH := /opt/homebrew/bin:/usr/local/bin:$(PATH)
SWARM_DIR := mlx-swarm
SWARM_BIN := $(SWARM_DIR)/target/release/mlx-swarm
VENV_PY := mlx-2b-bench/.venv/bin/python

.PHONY: help build test clippy fmt doctor serve-today serve-2b serve-solo-9b serve-solo-12b pilot-compare serve-wifi-9b serve-wifi-12b bench-offline clean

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
	@echo "  make serve-solo-9b   Start only Qwen3.5-9B (:8080)"
	@echo "  make serve-solo-12b  Start only Gemma 4 12B (:8080)"
	@echo "  make field-prepare   Build and check 12 local engineering fixtures"
	@echo "  make field-compare   Compare two strategies on Field-12 (manual wall power)"
	@echo "  make field-replay    Compare both on the historical scorecard issue (manual wall power)"
	@echo "  make pilot-compare   Compare three offline strategies on six development tasks"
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
	python3 -m unittest discover -s benchmarks/pilot-24
	python3 -m unittest discover -s benchmarks/field-12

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

serve-solo-9b:
	@./scripts/start_servers.sh solo-9b

serve-solo-12b:
	@./scripts/start_servers.sh solo-12b

PILOT_FLAGS := --apply --offline --no-auditor --no-planner --no-auto-tier --workers 2 --max-repairs 2 --budget-seconds 90 --budget-tokens 2048
pilot-compare: build
	python3 benchmarks/pilot-24/run_pilot.py --slice 6 --timeout 100 \
	  --arm "single:--strategy single $(PILOT_FLAGS)" \
	  --arm "fixed:--strategy fixed $(PILOT_FLAGS)" \
	  --arm "adaptive:--strategy adaptive $(PILOT_FLAGS)"

serve-wifi-9b:
	@./scripts/start_servers.sh wifi-9b

serve-wifi-12b:
	@./scripts/start_servers.sh wifi-12b

bench-offline:
	HF_HUB_OFFLINE=1 $(VENV_PY) scripts/bench_suite.py

clean:
	cd $(SWARM_DIR) && cargo clean

.PHONY: field-prepare field-compare field-replay
field-prepare:
	python3 benchmarks/field-12/prepare.py
	python3 benchmarks/field-12/replay.py

field-compare field-replay:
	@test "$(WALL_POWER)" = yes || { echo 'Confirm actual wall power with WALL_POWER=yes'; exit 1; }
	scripts/pilot_e2e.sh solo-9b $(patsubst field-compare,field,$@) --wall-power

.PHONY: capability-preflight capability-offline capability-report capability-run capability-resume capability-smoke
CAPABILITY := HF_HUB_OFFLINE=1 TRANSFORMERS_OFFLINE=1 CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 python3 -Bu benchmarks/capability/campaign.py
capability-preflight capability-offline:
	@$(CAPABILITY) $(patsubst capability-%,%,$@)

capability-report:
	@$(CAPABILITY) report $(if $(RUN),--run "$(RUN)")

capability-smoke:
	@$(CAPABILITY) smoke $(if $(filter yes,$(DRY_RUN)),--dry-run) $(if $(filter yes,$(WALL_POWER)),--wall-power)

capability-run capability-resume:
	@test "$(WALL_POWER)" = yes || { echo 'Confirm actual wall power with WALL_POWER=yes'; exit 1; }
	@$(CAPABILITY) $(patsubst capability-%,%,$@) --wall-power $(if $(RUN),--run "$(RUN)") $(if $(EXPERIMENT),--experiment "$(EXPERIMENT)")
