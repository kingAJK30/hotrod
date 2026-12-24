#!/usr/bin/env bash
# THROWAWAY (M0): full round 2. Safe to rerun after a kill: finished runs are skipped.
cd "$(dirname "$0")" || exit 1
V=$(for f in /sys/class/drm/card*/device/mem_info_vram_total; do echo "$(cat $f) ${f%total}used"; done | sort -n | tail -1 | cut -d' ' -f2)
P=; trap '[ -n "$P" ] && kill $P 2>/dev/null' EXIT; trap 'exit 130' INT TERM
for M in qwen3.5:9b gemma4:12b mimo-v2.6:9b-q4_K_M; do
  ollama ps 2>/dev/null | awk 'NR>1{print $1}' | while read m; do ollama stop $m >/dev/null 2>&1; done; sleep 5
  I=$(cat $V)
  for T in auto on; do
    D=round2/${M//:/-}-$T; mkdir -p $D
    N=$(cat $D/summary.jsonl 2>/dev/null | wc -l); [ "$N" -ge 40 ] && { echo "$D complete"; continue; }
    echo "=== $M think=$T idle_vram $I $(date +%T) (already done: $N)"
    ( while :; do cat $V; sleep 2; done >> $D/vram.txt ) & P=$!
    MODEL=$M THINK=$T OUT=$D ./run2.sh all 5; kill $P; P=; echo "peak_vram $(sort -n $D/vram.txt | tail -1)"
  done
done; date +%T
