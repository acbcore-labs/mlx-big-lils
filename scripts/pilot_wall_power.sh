#!/usr/bin/env bash
# Manual only. macOS can also report AC Power for a portable battery.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ ${1:-} != --wall-power && ${1:-} != --dry-run ]] || (( $# > 2 )); then
  echo "Connect the wall charger first. Run scripts/pilot_wall_power.sh --wall-power [checks|baseline|screen|matrix|all|v06|v06-components|v06-pairs|v06-screens|v06-blind]" >&2
  exit 2
fi
mode=$1
phase=${2:-all}
case "$phase" in
  checks|baseline|screen|matrix|all|v06|v06-components|v06-pairs|v06-screens|v06-blind) ;;
  *) echo "Unknown phase: $phase" >&2; exit 2 ;;
esac

check_power() {
  if ! pmset -g batt | grep -q 'AC Power'; then
    echo "External power missing. Stopping before next job." >&2
    exit 1
  fi
}
pilot() {
  if [[ $mode == --dry-run ]]; then
    scripts/pilot_e2e.sh "$@" --dry-run
    return
  fi
  check_power
  if [[ $2 == v06-* ]]; then scripts/pilot_e2e.sh "$@" --wall-power
  else scripts/pilot_e2e.sh "$@"; fi
}
if [[ $mode == --wall-power && ( "$phase" == checks || "$phase" == all ) ]]; then
  check_power
  cargo test --offline --manifest-path mlx-swarm/Cargo.toml
  check_power
  cargo clippy --offline --manifest-path mlx-swarm/Cargo.toml --all-targets -- -D warnings
  python3 -B -m unittest discover -s benchmarks/pilot-24 -p 'test_*.py'
fi
if [[ "$phase" == baseline || "$phase" == all ]]; then
  # Counterbalance strategy order and alternate the model that runs first.
  pilot solo-12b full
  pilot solo-9b full
  pilot solo-9b reverse
  pilot solo-12b reverse
fi
if [[ "$phase" == screen || "$phase" == all ]]; then
  pilot solo-9b policy-smoke
  pilot solo-9b observe
fi
if [[ "$phase" == matrix || "$phase" == all ]]; then
  pilot solo-9b policies
fi

if [[ $phase == v06 || $phase == v06-components ]]; then
  pilot solo-9b v06-components
fi
if [[ $phase == v06 || $phase == v06-pairs ]]; then
  pilot solo-9b v06-forward
  pilot solo-9b v06-reverse
fi
if [[ $phase == v06 || $phase == v06-screens ]]; then
  pilot solo-2b v06-screen
  pilot solo-12b v06-screen
fi
if [[ $phase == v06-blind ]]; then
  pilot solo-9b v06-blind
  pilot solo-9b v06-blind-reverse
fi
