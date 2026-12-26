//! 圧縮したファイルが壊れたとき、黙って違うものを返さず、戻せる部分は戻すこと。

mod common;

use coldreel::Mode;
use coldreel::archive::{Archive, Error, pack, partial_name, unpack, verify};
use common::*;
use std::fs;

fn quiet(_: u64, _: u64) {}

/// 3チャンクになる映像と、それを圧縮したもの。
fn sample(dir: &Dir) -> (Vec<u8>, Vec<u8>) {
    let data = clip(HD, 6, 40);
    pack(&dir.with("a.mov", &data), &dir.file("a.cold"), Mode::Fast, 2, &mut quiet).unwrap();
    (data, read(&dir.file("a.cold")))
}

#[test]
fn only_the_broken_part_is_lost() {
    let dir = Dir::new("part");
    let (data, mut cold) = sample(&dir);
    let middle = cold.len() / 2;
    cold[middle] ^= 1;
    let (broken, back) = (dir.with("b.cold", &cold), dir.file("b.mov"));
    let Err(Error::Damaged(lost)) = unpack(&broken, &back, 2, &mut quiet) else { panic!() };
    assert_eq!(lost.len(), 1);
    assert!(!back.exists());
    let partial = read(&partial_name(&back));
    assert_eq!(partial.len(), data.len());
    let lost = lost[0].start as usize..lost[0].end as usize;
    assert!(lost.len() < data.len() / 2);
    assert!(partial[lost.clone()].iter().all(|&b| b == 0));
    assert!(partial[..lost.start] == data[..lost.start] && partial[lost.end..] == data[lost.end..]);
}

#[test]
fn a_missing_end_loses_only_the_end() {
    let dir = Dir::new("end");
    let (data, mut cold) = sample(&dir);
    cold.truncate(cold.len() * 2 / 3);
    let (broken, back) = (dir.with("b.cold", &cold), dir.file("b.mov"));
    let Err(Error::Damaged(lost)) = unpack(&broken, &back, 2, &mut quiet) else { panic!() };
    assert_eq!((lost.len(), lost[0].end), (1, data.len() as u64));
    let kept = lost[0].start as usize;
    assert!(kept > data.len() / 3);
    assert!(read(&partial_name(&back))[..kept] == data[..kept]);
}

#[test]
fn a_broken_index_is_worked_around() {
    let dir = Dir::new("index");
    let (data, mut cold) = sample(&dir);
    let n = cold.len();
    cold[n - 60] ^= 255;
    let (broken, back) = (dir.with("b.cold", &cold), dir.file("b.mov"));
    assert!(matches!(unpack(&broken, &back, 2, &mut quiet), Err(Error::Format(_))));
    assert!(read(&partial_name(&back)) == data);
}

#[test]
fn every_flipped_byte_is_noticed() {
    let dir = Dir::new("flip");
    let data = clip(Spec { width: 32, height: 32, ..HD }, 6, 3);
    let cold = dir.file("a.cold");
    pack(&dir.with("a.mov", &data), &cold, Mode::Fast, 1, &mut quiet).unwrap();
    let good = read(&cold);
    for i in 0..good.len() {
        let mut bad = good.clone();
        bad[i] ^= 1 << (i % 8);
        fs::write(&cold, &bad).unwrap();
        // 予約の欄と方式の欄も、先頭のCRCに含まれる
        assert!(verify(&cold, 1, &mut quiet).is_err(), "{i}バイト目");
    }
    for n in 0..good.len() {
        fs::write(&cold, &good[..n]).unwrap();
        assert!(verify(&cold, 1, &mut quiet).is_err(), "{n}バイトで切れたもの");
    }
}

#[test]
fn newer_formats_are_refused() {
    let dir = Dir::new("newer");
    let (_, mut cold) = sample(&dir);
    cold[8] = 2;
    assert!(matches!(Archive::open(&dir.with("b.cold", &cold)), Err(Error::Format(m)) if m.contains("新しい")));
}

/// CRCの確認を通り抜けたとしても、でたらめな符号で止まったり、異常終了したりしない。
#[test]
fn garbage_does_not_crash_the_decoder() {
    use coldreel::chunk;
    let rounds: usize = std::env::var("COLDREEL_FUZZ").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let mut rng = Rng(11);
    for (name, spec) in specs() {
        let spec = Spec { width: spec.width.min(80), height: spec.height.min(48), ..spec };
        let frames: Vec<_> = (0..3).map(|t| frame(spec, 9, t)).collect();
        let mut at = 0;
        let mut spans = Vec::new();
        for f in &frames {
            spans.push((at, f.len()));
            at += f.len();
        }
        let data = frames.concat();
        for mode in [Mode::Fast, Mode::Small] {
            let p = chunk::pack(&data, &spans, mode);
            assert_eq!(p.frames, 3, "{name}");
            for _ in 0..rounds {
                let mut bad = p.payload.clone();
                for _ in 0..1 + rng.below(4) {
                    let i = rng.below(bad.len());
                    match rng.below(4) {
                        0 => bad[i] ^= 1 << rng.below(8),
                        1 => bad[i] = rng.next() as u8,
                        2 => bad.truncate(i.max(1)),
                        // 先頭（長さやヘッダー）を狙う
                        _ => bad[i % 300.min(p.payload.len()).min(i + 1)] = rng.next() as u8,
                    }
                }
                if let Some(out) = chunk::unpack(p.kind, &bad, data.len()) {
                    assert_eq!(out.len(), data.len());
                }
            }
        }
    }
}
