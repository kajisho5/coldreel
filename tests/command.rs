//! コマンドとしての動き：ファイル名、終了コード、表示。

mod common;

use common::*;
use std::process::{Command, Output};

fn run(args: &[&std::ffi::OsStr]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_coldreel")).args(args).output().unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

#[test]
fn pack_unpack_verify_info() {
    let dir = Dir::new("command");
    let data = clip(HD, 12, 20);
    let input = dir.with("素材 A.mov", &data);
    let cold = dir.file("素材 A.mov.cold");
    let o = run(&["pack".as_ref(), input.as_ref()]);
    assert_eq!(code(&o), 0, "{o:?}");
    assert!(String::from_utf8(o.stdout).unwrap().contains("%減"));
    assert!(o.stderr.is_empty());

    assert_eq!(code(&run(&["verify".as_ref(), cold.as_ref()])), 0);
    let o = run(&["info".as_ref(), cold.as_ref()]);
    assert!(String::from_utf8(o.stdout).unwrap().contains("高速"));

    // 元のファイルが残っている間は、上書きせずに止まる
    assert_eq!(code(&run(&["unpack".as_ref(), cold.as_ref()])), 1);
    std::fs::remove_file(&input).unwrap();
    assert_eq!(code(&run(&["unpack".as_ref(), cold.as_ref()])), 0);
    assert!(read(&input) == data);
}

#[test]
fn exit_codes() {
    let dir = Dir::new("codes");
    let text = dir.with("memo.txt", b"memo");
    assert_eq!(code(&run(&["pack".as_ref(), text.as_ref()])), 2);
    assert_eq!(code(&run(&["pack".as_ref(), dir.file("none.mov").as_ref()])), 1);
    assert_eq!(code(&run(&["verify".as_ref(), text.as_ref()])), 1);
    assert_eq!(code(&run(&["shrink".as_ref()])), 2);
    assert_eq!(code(&run(&["--help".as_ref()])), 0);
    assert_eq!(code(&run(&[])), 0);
    assert_eq!(dir.list(), ["memo.txt"]);
}
