#!/usr/bin/env bash
# フォルダの中のMOVを1本ずつ圧縮して戻し、元と同じことと、縮め残しがないことを確かめる。
# 使い方: check.sh <coldreel> <映像のフォルダ> <作業用の空のフォルダ>
set -euo pipefail
coldreel=$1 dir=$2 work=$3
n=0
for f in "$dir"/*.mov; do
  for mode in "" --small; do
    # 高圧縮は遅いので、名前が -large で終わるものでは試さない
    if [ -n "$mode" ] && [[ "$f" == *-large.mov ]]; then continue; fi
    n=$((n + 1))
    start=$(date +%s)
    out=$("$coldreel" pack $mode -o "$work/$n.cold" "$f")
    middle=$(date +%s)
    "$coldreel" unpack -o "$work/$n.mov" "$work/$n.cold" > /dev/null
    cmp "$f" "$work/$n.mov"
    if grep -q 読み解けない <<< "$out"; then
      echo "縮めていないフレームがある: $f"
      exit 1
    fi
    echo "$(basename "$f") $mode  $(head -1 <<< "$out")  圧縮$((middle - start))秒 解凍$(($(date +%s) - middle))秒"
  done
done
