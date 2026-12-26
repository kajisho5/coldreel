//! MOVファイルの中から、ProResのフレームの位置を探す。
//!
//! まず管理情報（`moov`）の表を読む。収録が途中で切れて表がないファイルは、中身を先頭から調べる。
//! ここで見つけるのは候補だけで、本当に読み解けるかは圧縮するときに確かめる。

use crate::io::ReadAt;
use crate::prores::frame_size;
use std::io;

/// 管理情報の大きさの上限。
const MAX_MOOV: u64 = 1 << 30;
const CODECS: [&[u8; 4]; 6] = [b"apch", b"apcn", b"apcs", b"apco", b"ap4h", b"ap4x"];

/// フレームの位置と長さ。
pub type Span = (u64, u64);

/// ProResのフレームの候補を、重なりなく昇順に返す。
pub fn find_frames(file: &impl ReadAt, len: u64) -> io::Result<Vec<Span>> {
    let mut spans = match top_level(file, len)? {
        Some(moov) => match tracks(&moov) {
            Some(spans) => spans,
            None => scan(file, len)?,
        },
        None => scan(file, len)?,
    };
    spans.sort_unstable();
    let mut end = 0;
    spans.retain(|&(at, n)| {
        let ok = at >= end && n > 0 && at.checked_add(n).is_some_and(|e| e <= len);
        if ok {
            end = at + n;
        }
        ok
    });
    Ok(spans)
}

/// ファイル直下を見て、管理情報を返す。見つからない、または分割形式（`moof`）ならNone。
fn top_level(file: &impl ReadAt, len: u64) -> io::Result<Option<Vec<u8>>> {
    let mut at = 0;
    let mut moov = None;
    while at + 8 <= len {
        let mut h = [0u8; 16];
        let n = (len - at).min(16) as usize;
        file.read_at(&mut h[..n], at)?;
        let small = u32::from_be_bytes(h[..4].try_into().unwrap()) as u64;
        let (size, header) = match small {
            0 => (len - at, 8),
            1 if n == 16 => (u64::from_be_bytes(h[8..].try_into().unwrap()), 16),
            s => (s, 8),
        };
        if size < header || size > len - at || &h[4..8] == b"moof" {
            return Ok(None);
        }
        if &h[4..8] == b"moov" && size <= MAX_MOOV {
            let mut b = vec![0; (size - header) as usize];
            file.read_at(&mut b, at + header)?;
            moov = Some(b);
        }
        at += size;
    }
    Ok(moov)
}

/// 直下のアトムを (種類, 中身) の列にする。
fn atoms(mut data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let size = if size == 0 { data.len() } else { size };
        let atom = data.get(..size).filter(|a| a.len() >= 8)?;
        data = &data[size..];
        Some((&atom[4..8], &atom[8..]))
    })
}

fn child<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    path.iter().try_fold(data, |d, name| atoms(d).find(|(k, _)| k == name).map(|(_, b)| b))
}

fn word(b: &[u8], at: usize) -> Option<u64> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as u64)
}

/// すべてのProResトラックのフレーム位置。表が読めないトラックがあればNone。
fn tracks(moov: &[u8]) -> Option<Vec<Span>> {
    let mut out = Vec::new();
    for (_, trak) in atoms(moov).filter(|(k, _)| k == b"trak") {
        let Some(table) = child(trak, &[b"mdia", b"minf", b"stbl"]) else { continue };
        let codec = child(table, &[b"stsd"]).and_then(|d| d.get(12..16));
        if codec.is_some_and(|c| CODECS.iter().any(|k| *k == c)) {
            samples(table, &mut out)?;
        }
    }
    Some(out)
}

fn samples(table: &[u8], out: &mut Vec<Span>) -> Option<()> {
    let sizes = child(table, &[b"stsz"])?;
    let runs = child(table, &[b"stsc"])?;
    let (offsets, wide) = match child(table, &[b"stco"]) {
        Some(d) => (d, false),
        None => (child(table, &[b"co64"])?, true),
    };
    let offset = |i: usize| {
        if wide {
            Some(u64::from_be_bytes(offsets.get(8 + i * 8..16 + i * 8)?.try_into().ok()?))
        } else {
            word(offsets, 8 + i * 4)
        }
    };
    let (fixed, count) = (word(sizes, 4)?, word(sizes, 8)? as usize);
    let size = |i: usize| if fixed > 0 { Some(fixed) } else { word(sizes, 12 + i * 4) };
    let (chunks, run_count) = (word(offsets, 4)? as usize, word(runs, 4)? as usize);
    let mut sample = 0;
    for r in 0..run_count {
        let first = word(runs, 8 + r * 12)? as usize;
        let per_chunk = word(runs, 12 + r * 12)?;
        let next = if r + 1 < run_count { word(runs, 20 + r * 12)? as usize } else { chunks + 1 };
        for chunk in first..next.min(chunks + 1) {
            let mut at = offset(chunk.checked_sub(1)?)?;
            for _ in 0..per_chunk {
                if sample == count {
                    return Some(());
                }
                let n = size(sample)?;
                out.push((at, n));
                at = at.checked_add(n)?;
                sample += 1;
            }
        }
    }
    (sample == count).then_some(())
}

/// 先頭から順に、フレームらしい並びを探す。
fn scan(file: &impl ReadAt, len: u64) -> io::Result<Vec<Span>> {
    const WINDOW: usize = 4 << 20;
    /// 長さ・識別子・ヘッダーの長さ
    const NEED: usize = 10;
    let mut out = Vec::new();
    let mut buf = vec![0; WINDOW];
    let mut at = 0u64;
    while at + NEED as u64 <= len {
        let n = (len - at).min(WINDOW as u64) as usize;
        file.read_at(&mut buf[..n], at)?;
        let data = &buf[..n];
        let mut i = 0;
        let mut jump = None;
        while i + NEED <= n {
            if data[i + 4] == b'i'
                && let Some(size) = frame_size(&data[i..])
                && at + (i + size) as u64 <= len
            {
                out.push((at + i as u64, size as u64));
                i += size;
                if i + NEED > n {
                    jump = Some(at + i as u64);
                }
            } else {
                i += 1;
            }
        }
        at = jump.unwrap_or(at + i as u64);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
        v.extend(kind);
        v.extend(body);
        v
    }

    fn words(v: &[u32]) -> Vec<u8> {
        v.iter().flat_map(|w| w.to_be_bytes()).collect()
    }

    /// フレーム3つを2つのチャンクに分けて置いた、最小のMOV。
    fn sample(codec: &[u8; 4]) -> Vec<u8> {
        let mut stsd = words(&[0, 1, 16]);
        stsd.extend(codec);
        stsd.extend(words(&[0, 0]));
        let table = [
            atom(b"stsd", &stsd),
            atom(b"stsc", &words(&[0, 2, 1, 2, 1, 2, 1, 1])),
            atom(b"stsz", &words(&[0, 0, 3, 10, 20, 30])),
            atom(b"stco", &words(&[0, 2, 8, 50])),
        ]
        .concat();
        let trak = atom(b"trak", &atom(b"mdia", &atom(b"minf", &atom(b"stbl", &table))));
        [atom(b"mdat", &[7; 100]), atom(b"moov", &trak)].concat()
    }

    #[test]
    fn reads_the_sample_tables() {
        let d = sample(b"apch");
        assert_eq!(find_frames(&&d[..], d.len() as u64).unwrap(), [(8, 10), (18, 20), (50, 30)]);
        let d = sample(b"avc1");
        assert_eq!(find_frames(&&d[..], d.len() as u64).unwrap(), []);
    }

    #[test]
    fn scans_when_there_is_no_table() {
        let mut frame = words(&[60]);
        frame.extend(b"icpf");
        frame.extend([0, 20]);
        frame.resize(60, 1);
        let d = [&[9u8; 33][..], &frame, &[5; 7], &frame, &frame[..30]].concat();
        assert_eq!(find_frames(&&d[..], d.len() as u64).unwrap(), [(33, 60), (100, 60)]);
    }

    #[test]
    fn broken_tables_do_not_panic() {
        let good = sample(b"ap4h");
        for i in 0..good.len() {
            for v in [0, 1, 127, 255] {
                let mut d = good.clone();
                d[i] = v;
                let spans = find_frames(&&d[..], d.len() as u64).unwrap();
                assert!(spans.iter().all(|&(at, n)| at + n <= d.len() as u64));
            }
            find_frames(&&good[..i], i as u64).unwrap();
        }
    }
}
