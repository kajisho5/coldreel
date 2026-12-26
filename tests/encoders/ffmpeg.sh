#!/usr/bin/env bash
# ffmpegの2つのProResエンコーダーで映像を作り、確かめる。
# 使い方: ffmpeg.sh [coldreel]
set -euo pipefail
coldreel=${1:-target/release/coldreel}
dir=$(mktemp -d)
mkdir "$dir/work"
make() { # 名前 大きさ 残りの引数
  ffmpeg -v error -f lavfi -i "testsrc2=s=$2:r=30,noise=alls=12:allf=t" -f lavfi -i "sine=440" -frames:v 20 \
    -shortest -c:a pcm_s24le "${@:3}" "$dir/$1.mov"
}
for p in 0 1 2 3; do make "ks$p" 640x360 -c:v prores_ks -profile:v $p -pix_fmt yuv422p10le; done
make ks4444 640x360 -c:v prores_ks -profile:v 4 -pix_fmt yuv444p10le
make ksxq-alpha 640x360 -c:v prores_ks -profile:v 5 -pix_fmt yuva444p10le -alpha_bits 16
make aw 640x360 -c:v prores_aw -profile:v 3 -pix_fmt yuv422p10le
make interlaced 720x486 -c:v prores_ks -profile:v 2 -pix_fmt yuv422p10le -flags +ildct
make odd 642x358 -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le
make hd-large 1920x1080 -c:v prores_ks -profile:v 3 -pix_fmt yuv422p10le
bash "$(dirname "$0")/check.sh" "$coldreel" "$dir" "$dir/work"
