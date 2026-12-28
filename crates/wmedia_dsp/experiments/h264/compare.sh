#!/usr/bin/env bash
# Usage from a clean checkout: bash compare.sh CONTROL CANDIDATE NEW_RESULTS_DIR
set -euo pipefail
control=$1
candidate=$2
out=$3
mkdir "$out"
for route in zero baseline live recording; do
    mode=(--mode "$route")
    if [[ $route == baseline ]]; then mode=(--mode zero --profile baseline); fi
    uv run --no-project --python 3.14 python crates/wmedia_bench/tools/bench.py video enc h264 compare \
      "$control" "$candidate" --preset mac-dev4 --split regression \
      --input camera720 --input camera1080 --input game720 --input game1080 \
      --input screen720 --input screen1080 "${mode[@]}" --rounds 4 --identical --no-reference \
      --load-log "$out/$route-load.csv" > "$out/$route.csv" 2> "$out/$route.log" || {
        tail -8 "$out/$route.log"
        exit 1
      }
    tail -7 "$out/$route.log"
done
