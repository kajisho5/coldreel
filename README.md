# coldreel

ProResのMOVを、**1バイトも変えずに**小さくして保管するコマンドです。Mac・Windows・Linuxで動きます。

ProResは「すでに圧縮されたデータ」なので、zipやzstdではほとんど縮みません。coldreelは、ProResの中の最後の符号だけをほどき、まわりの画素や前のフレームから予測し直して詰め直します。戻すと、元のファイルと1バイトも違いません。画質も音声もタイムコードも変わりません。

## どれくらい縮むか

| 素材 | zstd（最高設定） | coldreel（高速） | coldreel（高圧縮） |
|---|---|---|---|
| iPhone 17 Pro Maxで撮影、ProRes 422 HQ、1080p30、HDR（96.1MB） | 1.3%減 | **30.4%減** | **33.6%減** |
| 公開されている動画素材を、ffmpegでProResにしたもの（11本） | 0〜4%減 | 16〜33%減 | 18〜40%減 |
| 静止画のスライド | — | 42%減 | 44%減 |

ノイズの多い映像ほど縮みません。動きの少ない映像ほどよく縮みます。

速さの目安（2コアの仮想マシン、Xeon 2.6GHz、上のiPhoneの素材）：

| | 圧縮（元との照合を含む） | 解凍 |
|---|---|---|
| 高速 | 毎秒8MB | 毎秒16MB |
| 高圧縮 | 毎秒1.4MB | 毎秒2.8MB |

コア数にほぼ比例して速くなります。メモリは、1080pで1スレッドあたり約60MB使います。

## 入れ方

[リリースのページ](https://github.com/kajisho5/coldreel/releases/latest)から、自分のOS用のファイルをダウンロードします。

**Mac**（`coldreel-<バージョン>.zip`。AppleシリコンとIntelの両方に対応、Appleの公証済み）

```sh
cd ~/Downloads
unzip coldreel-*.zip
sudo mkdir -p /usr/local/bin
sudo mv coldreel/coldreel /usr/local/bin/
```

**Windows**：`coldreel-windows-x64.exe` を `coldreel.exe` という名前に変え、好きなフォルダに置いて、ターミナルで使います。

**Linux**

```sh
curl -L -o coldreel https://github.com/kajisho5/coldreel/releases/latest/download/coldreel-linux-x64
chmod +x coldreel
sudo mv coldreel /usr/local/bin/
```

Rustがあれば、`cargo install --git https://github.com/kajisho5/coldreel` でも入ります。

## 使い方

```sh
coldreel pack 素材A.mov             # 圧縮する → 素材A.mov.cold
coldreel pack --small 素材A.mov     # もっと小さくする（時間は約6倍）
coldreel unpack 素材A.mov.cold      # 元に戻す → 素材A.mov
coldreel verify 素材A.mov.cold      # 壊れていないか調べる
coldreel info 素材A.mov.cold        # 減った割合と中身を見る
```

- 元のファイルは変更も削除もしません。同じ名前のファイルがあれば、上書きせずに止まります
- 出力するファイルの名前は `-o`、使うスレッドの数は `--threads` で指定できます
- `.cold` のままでは再生も編集もできません。使う前に `unpack` で戻してください

## 安全のための仕組み

- 圧縮したデータをその場で解凍し、元と1バイトずつ比べます。1か所でも違えば、その部分は縮めずに入れます
- 書き終えたら、ディスクから読み直して確かめます。ここまで通ってから、ファイルに本来の名前を付けます
- 解凍したときは、全体のSHA-256が圧縮前と同じことを確かめます
- ファイルの一部が壊れても、ほかの部分は戻せます。戻せない範囲を0で埋めた `.partial` というファイルを残し、範囲を表示します

それでも、元のファイルを消す前に、別の場所にも控えを持つことをおすすめします。

## 対応している映像

- ProRes 422 Proxy / LT / 422 / HQ、4444 / 4444 XQ（アルファチャンネルは縮めず、そのまま入れます）
- プログレッシブとインターレース、8192×8192画素まで
- QuickTime（.mov）。録画が途中で切れて、再生できなくなったファイルも縮みます

ProRes RAWには対応していません。読み解けないフレームがあっても、その部分を縮めずに入れるだけで、ファイル全体は必ず元に戻せます。

**確認した範囲**：iPhone 17 Pro Maxの1080p 1本、Apple純正エンコーダーのテスト映像6本、ffmpeg（`prores_ks`・`prores_aw`）で作った映像で、元と完全に一致することを確かめました。iPhone以外のカメラ・収録機・編集ソフトが書いたProResは、まだ確かめていません。

## 仕組みと形式

- [仕組みと、試してやめたこと](docs/DESIGN.md)
- [ファイルの形式](docs/FORMAT.md)：バージョン1のファイルは、これから先のcoldreelでも必ず読めるようにします

## ライセンス

[MIT](LICENSE)

ProRes、QuickTime、iPhoneは、Apple Inc.の商標です。このソフトはAppleと関係ありません。
