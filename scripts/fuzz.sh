#!/usr/bin/env bash
# Fuzzes every target in fuzz/ for a while each (default 30 s), starting from
# fuzz/seeds/ and the local corpus. Needs nightly and cargo-fuzz:
#   rustup toolchain install nightly --profile minimal && cargo install cargo-fuzz
# Usage: scripts/fuzz.sh [seconds per target] [target...]
set -euo pipefail

cd "$(dirname "$0")/../fuzz"
seconds="${1:-30}"
shift || true
toolchain="${FUZZ_TOOLCHAIN:-nightly}"
targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
    mapfile -t targets < <(cargo "+$toolchain" fuzz list)
fi

for target in "${targets[@]}"; do
    echo "== $target (${seconds} s)"
    mkdir -p "corpus/$target"
    seeds=()
    [ -d "seeds/$target" ] && seeds=("seeds/$target")
    cargo "+$toolchain" fuzz run "$target" "corpus/$target" "${seeds[@]}" -- \
        -max_total_time="$seconds" -max_len=4096 -print_final_stats=1 2>&1 |
        grep -E '^(Done|stat::number_of_executed_units)|panicked|SUMMARY|ERROR|Test unit written' || true
    # cargo-fuzz exits non-zero on a crash; the pipe hides that, so check for the artifact.
    if compgen -G "artifacts/$target/*" > /dev/null; then
        echo "crash found: see fuzz/artifacts/$target/" >&2
        exit 1
    fi
done
