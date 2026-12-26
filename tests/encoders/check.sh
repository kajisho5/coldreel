#!/usr/bin/env bash
# フォルダの中のMOVを1本ずつ圧縮して戻し、元と同じことと、縮め残しがないことを確かめる。
# 使い方: check.sh <coldreel> <映像のフォルダ> <作業用の空のフォルダ>
set -euo pipefail
coldreel=$1 dir=$2 work=$3
TIMEFORMAT=%R
n=0
try() { # 映像 packに渡す引数
  local f=$1 pack unpack
  shift
  n=$((n + 1))
  pack=$({ time "$coldreel" pack "$@" -o "$work/$n.cold" "$f" > "$work/$n.txt"; } 2>&1)
  unpack=$({ time "$coldreel" unpack --threads 1 -o "$work/$n.mov" "$work/$n.cold" > /dev/null; } 2>&1)
  cmp "$f" "$work/$n.mov"
  if grep -q 読み解けない "$work/$n.txt"; then
    echo "縮めていないフレームがある: $f"
    exit 1
  fi
  echo "$(basename "$f") $*  $(head -1 "$work/$n.txt")  圧縮${pack}秒 解凍（1スレッド）${unpack}秒"
}
for f in "$dir"/*.mov; do
  try "$f"
  if [[ "$f" == *-large.mov ]]; then
    try "$f" --threads 1 # 高圧縮は遅いので、長いものでは試さない
  else
    try "$f" --small
  fi
done
