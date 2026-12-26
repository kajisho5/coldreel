//! テスト用のProResとMOVを、その場で作る。実際に撮った映像は使わない。
#![allow(dead_code)]

use coldreel::prores::{Frame, Picture, Slice, empty_planes, places, shapes};
use std::fs;
use std::path::{Path, PathBuf};

/// 種を決めた乱数。
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let z = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let z = (z ^ z >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ z >> 31
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

#[derive(Clone, Copy)]
pub struct Spec {
    pub width: usize,
    pub height: usize,
    pub full_chroma: bool,
    /// 0:プログレッシブ 1:上のフィールドが先 2:下のフィールドが先
    pub interlace: u8,
    pub alpha: bool,
    /// 係数の大きさの目安。0なら真っ黒
    pub level: usize,
    /// 仕様で許されている、普通の機器が書かない部分も入れる
    pub odd: bool,
}

pub const HD: Spec =
    Spec { width: 208, height: 120, full_chroma: false, interlace: 0, alpha: false, level: 40, odd: false };

/// いろいろな形の映像。
pub fn specs() -> Vec<(&'static str, Spec)> {
    vec![
        ("422", HD),
        ("4444", Spec { full_chroma: true, ..HD }),
        ("alpha", Spec { full_chroma: true, alpha: true, ..HD }),
        ("upper", Spec { interlace: 1, height: 118, ..HD }),
        ("lower", Spec { interlace: 2, height: 121, ..HD }),
        ("tiny", Spec { width: 2, height: 2, ..HD }),
        ("black", Spec { level: 0, ..HD }),
        ("large", Spec { level: 30_000, ..HD }),
        ("odd", Spec { odd: true, ..HD }),
    ]
}

pub fn frame(s: Spec, seed: u64, t: usize) -> Vec<u8> {
    let mut header = vec![0; 8];
    header[4..].copy_from_slice(b"icpf");
    let mut h = vec![0u8; 20 + 128];
    h[1] = 148;
    h[8..10].copy_from_slice(&(s.width as u16).to_be_bytes());
    h[10..12].copy_from_slice(&(s.height as u16).to_be_bytes());
    h[12] = if s.full_chroma { 3 << 6 } else { 2 << 6 } | s.interlace << 2;
    h[17] = if s.alpha { 2 } else { 0 };
    h[19] = 3;
    for z in 0..64 {
        h[20 + z] = (4 + (z / 8 + z % 8) / 3) as u8;
        h[84 + z] = (4 + (z / 8 + z % 8) / 2) as u8;
    }
    header.extend(h);

    // 絵の中身は種で決め、時間がたつと少しだけ変わるようにする
    let mut still = Rng(seed);
    let mut noise = Rng(seed ^ (t as u64 + 1) << 32);
    let mut pictures = Vec::new();
    for shape in shapes(&header).unwrap() {
        let mut ph = vec![8 << 3, 0, 0, 0, 0, 0, 0, 3 << 4];
        if s.odd {
            ph[0] = 9 << 3;
            ph.push(77);
        }
        let places = places(&shape, &ph).unwrap();
        let mut planes = empty_planes(&shape);
        for p in &mut planes {
            for b in &mut p.blocks {
                b[0] = (still.below(400) as i16 - 200) + noise.below(3) as i16;
                for (z, v) in b.iter_mut().enumerate().skip(1) {
                    let size = s.level / ((z / 8 + z % 8) * (z / 8 + z % 8) + 1);
                    let v0 = still.below(size * 2 + 1) as i32 - size as i32;
                    let v1 = noise.below(size / 8 * 2 + 1) as i32 - (size / 8) as i32;
                    *v = (v0 + v1).clamp(-32_000, 32_000) as i16;
                }
            }
        }
        let slices = places
            .iter()
            .map(|_| Slice {
                q: 1 + still.below(6) as u8,
                extra: if s.odd { vec![1, 2, noise.below(256) as u8] } else { Vec::new() },
                pad: if s.odd { [0, noise.below(4) as u32, 300] } else { [0; 3] },
                alpha: if s.alpha { (0..still.below(90)).map(|i| (i * 7 + t) as u8).collect() } else { Vec::new() },
            })
            .collect();
        pictures.push(Picture { header: ph, shape, planes, places, slices });
    }
    let tail = if s.odd { vec![0; 100] } else { Vec::new() };
    let mut out = Vec::new();
    Frame { header, pictures, tail }.write(&mut out, 1 << 28).unwrap();

    // 長さの欄を、実際の長さで埋める
    let mut at = 156;
    for p in shapes(&out[..156]).unwrap() {
        let header_len = (out[at] >> 3) as usize;
        let n = places(&p, &out[at..at + header_len]).unwrap().len();
        let sizes = (0..n).map(|i| u16::from_be_bytes(out[at + header_len + i * 2..][..2].try_into().unwrap()));
        let size = header_len + n * 2 + sizes.map(usize::from).sum::<usize>();
        out[at + 1..at + 5].copy_from_slice(&(size as u32).to_be_bytes());
        at += size;
    }
    let len = out.len() as u32;
    out[..4].copy_from_slice(&len.to_be_bytes());
    out
}

fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

fn words(v: impl IntoIterator<Item = usize>) -> Vec<u8> {
    v.into_iter().flat_map(|w| (w as u32).to_be_bytes()).collect()
}

/// フレームの間に音声のようなデータをはさんだMOV。
pub fn mov(frames: &[Vec<u8>]) -> Vec<u8> {
    let mut rng = Rng(99);
    let mut out = [atom(b"ftyp", b"qt  \0\0\0\0qt  "), vec![0; 8]].concat();
    let start = out.len() - 8;
    let mut at = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        if i % 3 == 0 {
            out.extend((0..rng.below(3000)).map(|_| rng.next() as u8));
        }
        at.push(out.len());
        out.extend(f);
    }
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
    out[start + 4..start + 8].copy_from_slice(b"mdat");
    let stsd = [words([0, 1, 16]), b"apch".to_vec(), words([0, 0])].concat();
    let n = frames.len();
    let table = [
        atom(b"stsd", &stsd),
        atom(b"stsc", &words([0, 1, 1, 1, 1])),
        atom(b"stsz", &words([0, 0, n].into_iter().chain(frames.iter().map(Vec::len)))),
        atom(b"stco", &words([0, n].into_iter().chain(at))),
    ];
    let trak = atom(b"trak", &atom(b"mdia", &atom(b"minf", &atom(b"stbl", &table.concat()))));
    out.extend(atom(b"moov", &trak));
    out
}

pub fn clip(s: Spec, seed: u64, frames: usize) -> Vec<u8> {
    mov(&(0..frames).map(|t| frame(s, seed, t)).collect::<Vec<_>>())
}

/// テストごとの作業フォルダ。終わったら消す。
pub struct Dir(PathBuf);

impl Dir {
    pub fn new(name: &str) -> Dir {
        let p = std::env::temp_dir().join(format!("coldreel-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        Dir(p)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    pub fn with(&self, name: &str, data: &[u8]) -> PathBuf {
        let p = self.file(name);
        fs::write(&p, data).unwrap();
        p
    }

    /// フォルダの中のファイル名。
    pub fn list(&self) -> Vec<String> {
        let mut v: Vec<_> =
            fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        v.sort();
        v
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn read(p: &Path) -> Vec<u8> {
    fs::read(p).unwrap()
}
