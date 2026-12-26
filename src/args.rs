//! コマンドの引数。

use coldreel::Mode;
use std::ffi::OsString;
use std::path::PathBuf;

pub const HELP: &str = "\
coldreel — ProResのMOVを、1バイトも変えずに小さくして保管する

使い方:
  coldreel pack 素材A.mov            圧縮する（高速）
  coldreel pack --small 素材A.mov    圧縮する（高圧縮。時間がかかる）
  coldreel unpack 素材A.mov.cold     元のファイルに戻す
  coldreel verify 素材A.mov.cold     壊れていないか調べる
  coldreel info 素材A.mov.cold       減った割合と中身を表示する

オプション:
  -o, --output 名前    出力するファイルの名前（pack と unpack）
  --threads 数         使うスレッドの数。標準は全コア
  -h, --help           この説明を表示する
  -V, --version        バージョンを表示する

元のファイルは変更も削除もしません。同じ名前のファイルがあれば、上書きせずに止まります。
終了コード: 0 成功 / 1 照合の失敗・破損・読み書きの失敗 / 2 使い方の誤り";

#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Version,
    Pack { input: PathBuf, output: PathBuf, mode: Mode, threads: usize },
    Unpack { input: PathBuf, output: PathBuf, threads: usize },
    Verify { input: PathBuf, threads: usize },
    Info { input: PathBuf },
}

const EXT: &str = "cold";

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let Some(name) = args.next() else { return Ok(Command::Help) };
    let name = name.to_string_lossy().into_owned();
    match name.as_str() {
        "-h" | "--help" | "help" => return Ok(Command::Help),
        "-V" | "--version" => return Ok(Command::Version),
        "pack" | "unpack" | "verify" | "info" => {}
        other => return Err(format!("「{other}」というコマンドはありません")),
    }
    let (mut input, mut output, mut threads, mut small) = (None, None, None, false);
    let mut only_files = false;
    while let Some(a) = args.next() {
        let text = a.to_str().unwrap_or("");
        match text {
            _ if only_files || !text.starts_with('-') => {
                if input.replace(PathBuf::from(&a)).is_some() {
                    return Err("ファイルは1つだけ指定してください".into());
                }
            }
            "--" => only_files = true,
            "-h" | "--help" => return Ok(Command::Help),
            "--small" if name == "pack" => small = true,
            "-o" | "--output" if name == "pack" || name == "unpack" => {
                output = Some(PathBuf::from(args.next().ok_or("-o の後に、出力するファイルの名前が要ります")?));
            }
            "--threads" if name != "info" => {
                let n = args.next().and_then(|n| n.to_str()?.parse().ok()).filter(|n| (1..=1024).contains(n));
                threads = Some(n.ok_or("--threads の後に、1〜1024の数が要ります")?);
            }
            _ => return Err(format!("「{name}」に「{text}」は使えません")),
        }
    }
    let input = input.ok_or_else(|| format!("{name} するファイルを指定してください"))?;
    let threads = threads.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get()));
    Ok(match name.as_str() {
        "pack" => {
            let mode = if small { Mode::Small } else { Mode::Fast };
            let output = output.unwrap_or_else(|| {
                let mut o = input.clone().into_os_string();
                o.push(format!(".{EXT}"));
                o.into()
            });
            Command::Pack { input, output, mode, threads }
        }
        "unpack" => {
            let output = match output {
                Some(o) => o,
                None if input.extension().is_some_and(|e| e == EXT) => input.with_extension(""),
                None => {
                    return Err(format!(
                        "名前が .{EXT} で終わっていません。-o で出力するファイルの名前を指定してください"
                    ));
                }
            };
            Command::Unpack { input, output, threads }
        }
        "verify" => Command::Verify { input, threads },
        _ => Command::Info { input },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(OsString::from))
    }

    #[test]
    fn chooses_output_names() {
        let Ok(Command::Pack { output, mode, .. }) = p("pack a.mov") else { panic!() };
        assert_eq!((output, mode), (PathBuf::from("a.mov.cold"), Mode::Fast));
        let Ok(Command::Unpack { output, .. }) = p("unpack d/a.mov.cold") else { panic!() };
        assert_eq!(output, PathBuf::from("d/a.mov"));
        let Ok(Command::Unpack { output, threads, .. }) = p("unpack x -o y --threads 3") else { panic!() };
        assert_eq!((output, threads), (PathBuf::from("y"), 3));
    }

    #[test]
    fn refuses_mistakes() {
        for line in [
            "paku a",
            "pack",
            "pack a b",
            "unpack a",
            "verify --small a",
            "info --threads 2 a",
            "pack a -o",
            "pack a --threads 0",
        ] {
            assert!(p(line).is_err(), "{line}");
        }
        assert_eq!(p(""), Ok(Command::Help));
        assert!(p("pack -- -x.mov").is_ok());
    }
}
