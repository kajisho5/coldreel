//! 圧縮して戻すと、1バイトも違わないこと。

mod common;

use coldreel::Mode;
use coldreel::archive::{Archive, Error, pack, unpack, verify};
use coldreel::prores::Frame;
use common::*;

const MODES: [Mode; 2] = [Mode::Fast, Mode::Small];

#[test]
fn frames_are_rebuilt_exactly() {
    for (name, spec) in specs() {
        let f = frame(spec, 5, 0);
        let mut out = Vec::new();
        Frame::parse(&f).expect(name).write(&mut out, f.len()).expect(name);
        assert!(out == f, "{name}");
    }
}

#[test]
fn every_kind_of_video_comes_back() {
    let dir = Dir::new("kinds");
    for (name, spec) in specs() {
        for (mode, frames) in MODES.into_iter().zip([18, 3]) {
            let data = clip(spec, 1, frames);
            let input = dir.with(&format!("{name}.mov"), &data);
            let (cold, back) = (dir.file(&format!("{name}{mode:?}.cold")), dir.file(&format!("{name}{mode:?}.mov")));
            let s = pack(&input, &cold, mode, 3, &mut |_, _| {}).unwrap();
            assert_eq!((s.frames, s.skipped), (frames as u64, 0), "{name}");
            assert_eq!(s.packed, cold.metadata().unwrap().len(), "{name}");
            assert!(s.packed < s.original, "{name}: {} → {}", s.original, s.packed);
            unpack(&cold, &back, 3, &mut |_, _| {}).unwrap();
            assert!(read(&back) == data, "{name} {mode:?}");
        }
    }
}

#[test]
fn number_of_threads_does_not_change_the_file() {
    let dir = Dir::new("threads");
    let input = dir.with("a.mov", &clip(HD, 2, 70));
    let files = [1, 2, 7, 32].map(|n| {
        let cold = dir.file(&format!("{n}.cold"));
        pack(&input, &cold, Mode::Fast, n, &mut |_, _| {}).unwrap();
        assert!(verify(&cold, n, &mut |_, _| {}).is_ok());
        read(&cold)
    });
    assert!(files.iter().all(|f| *f == files[0]));
}

#[test]
fn unreadable_frames_are_kept_as_they_are() {
    let dir = Dir::new("mixed");
    let mut frames: Vec<_> = (0..20).map(|t| frame(HD, 3, t)).collect();
    let mut rng = Rng(8);
    for i in [0, 4, 5, 19] {
        frames[i][400..].iter_mut().for_each(|b| *b = rng.next() as u8);
    }
    let data = mov(&frames);
    let (input, cold, back) = (dir.with("a.mov", &data), dir.file("a.cold"), dir.file("b.mov"));
    let s = pack(&input, &cold, Mode::Fast, 2, &mut |_, _| {}).unwrap();
    assert_eq!((s.frames, s.skipped), (16, 4));
    unpack(&cold, &back, 2, &mut |_, _| {}).unwrap();
    assert!(read(&back) == data);
}

#[test]
fn recording_cut_off_before_the_index_still_shrinks() {
    let dir = Dir::new("cut");
    let mut data = clip(HD, 4, 10);
    data.truncate(data.len() * 9 / 10);
    let (input, cold, back) = (dir.with("a.mov", &data), dir.file("a.cold"), dir.file("b.mov"));
    let s = pack(&input, &cold, Mode::Fast, 2, &mut |_, _| {}).unwrap();
    assert!(s.frames >= 8, "{}", s.frames);
    unpack(&cold, &back, 2, &mut |_, _| {}).unwrap();
    assert!(read(&back) == data);
}

#[test]
fn files_without_prores_are_refused_and_leave_nothing() {
    let dir = Dir::new("none");
    for (name, data) in [("empty", vec![]), ("text", b"hello".to_vec()), ("zeros", vec![0; 100_000])] {
        let input = dir.with(name, &data);
        assert!(matches!(pack(&input, &dir.file("x.cold"), Mode::Fast, 2, &mut |_, _| {}), Err(Error::NoVideo)));
    }
    assert_eq!(dir.list(), ["empty", "text", "zeros"]);
}

#[test]
fn existing_files_are_never_overwritten() {
    let dir = Dir::new("exists");
    let input = dir.with("a.mov", &clip(HD, 5, 2));
    let (cold, other) = (dir.file("a.cold"), dir.with("keep", b"keep"));
    assert!(pack(&input, &other, Mode::Fast, 1, &mut |_, _| {}).is_err());
    pack(&input, &cold, Mode::Fast, 1, &mut |_, _| {}).unwrap();
    assert!(unpack(&cold, &other, 1, &mut |_, _| {}).is_err());
    assert_eq!(read(&other), b"keep");
    assert_eq!(dir.list(), ["a.cold", "a.mov", "keep"]);
}

/// 保存しておいた形式バージョン1のファイルが、いつまでも読めること。どのOSとCPUでも、同じファイルができること。
/// ここが失敗したら、形式を変えてしまっている。見本を作り直してはいけない。
#[test]
fn old_files_can_still_be_read() {
    let dir = Dir::new("golden");
    let golden = |name: &str| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name);
    let data = clip(Spec { width: 96, height: 64, ..HD }, 7, 18);
    let input = dir.with("a.mov", &data);
    for (name, mode) in [("v1-fast.cold", Mode::Fast), ("v1-small.cold", Mode::Small)] {
        let (back, again) = (dir.file(&format!("{name}.mov")), dir.file(name));
        unpack(&golden(name), &back, 2, &mut |_, _| {}).unwrap();
        assert!(read(&back) == data, "{name}");
        pack(&input, &again, mode, 2, &mut |_, _| {}).unwrap();
        assert!(read(&again) == read(&golden(name)), "{name}");
        assert_eq!(Archive::open(&golden(name)).unwrap().1.mode, mode);
    }
}

/// 見本を作る。形式の新しいバージョンを足すときだけ、手で実行する。
#[test]
#[ignore]
fn make_golden_files() {
    let dir = Dir::new("make");
    let input = dir.with("a.mov", &clip(Spec { width: 96, height: 64, ..HD }, 7, 18));
    for (name, mode) in [("v1-fast.cold", Mode::Fast), ("v1-small.cold", Mode::Small)] {
        let to = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name);
        pack(&input, &to, mode, 1, &mut |_, _| {}).unwrap();
    }
}
