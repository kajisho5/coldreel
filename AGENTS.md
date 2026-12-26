# coldreel

ProResのMOVを1バイトも変えずに小さくするコマンド。Rust、標準ライブラリだけ。

## 守ること

- **形式バージョン1を変えない。** `src/model/` と `src/coder.rs` の計算を少しでも変えると、これまでのファイルが読めなくなる。`tests/golden/` のテストが失敗したら、見本ではなくコードを戻す。形式を変えるときは、新しいバージョンやチャンクの種類を足し、古いものを読むコードを残す
- 確率の計算に小数を使わない。CPUによる違いが出ると、別の機械で解凍できない
- 圧縮したらその場で解凍して比べる処理（`chunk::pack`）を外さない。速くするために省かない
- 元のファイルを変えない、消さない。同じ名前のファイルを上書きしない
- 依存ライブラリと `unsafe` を足さない
- 実際に撮った映像をリポジトリに入れない。テスト用の映像は `tests/common/` でその場で作る
- 製品名に「ProRes」を入れない（Appleの商標）

## 検査

```sh
cargo test                                    # 全部のテスト
cargo fmt --check && cargo clippy --all-targets -- -D warnings
COLDREEL_FUZZ=4000 cargo test --test damaged  # 壊れたデータを大量に読ませる（約5分）
bash tests/encoders/ffmpeg.sh                 # ffmpegのProResで確かめる
```

速さを変える変更は、`docs/DESIGN.md` の表を見てから始める。そこにある「採用しなかったもの」を、理由が変わっていないのに繰り返さない。測るときは新旧を交互に何度も走らせる（1回ごとのばらつきが1割ある）。

## リリース

`Cargo.toml` の `version` を上げ、`CHANGELOG.md` に同じ番号の見出しを足してmainに入れると、GitHub Actionsがビルド・署名・公証・リリースまで行う。Macの署名と公証は `kajisho5/runway` の共通ワークフローを使う。
