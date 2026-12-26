//! チャンク1つ分の圧縮と解凍。ファイルの読み書きはしない。
//!
//! ProResのチャンクの中身は、次の順に並べる。
//!
//! 1. フレーム数
//! 2. フレームごとの「直前にある、映像以外のバイト数」と「フレームの長さ」
//! 3. 映像以外のバイト（音声や、読み解けなかったフレーム）
//! 4. 算術符号
//!
//! 数は7ビットずつの可変長で書く。最後のフレームより後ろの長さは、チャンク全体の長さから求める。

use crate::coder::{Decoder, Encoder};
use crate::model::{Mode, Session};
use crate::prores::{Frame, frame_size};

/// 1チャンクにまとめるフレーム数。増やすと縮むが、並列にしにくくなる。
pub const FRAMES: usize = 16;
/// 1チャンクの、元の長さの上限。これより長いチャンクは壊れているとみなす。
pub const MAX_LEN: usize = 256 << 20;

/// チャンクの種類。ファイルに書く番号なので、変えてはいけない。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Raw = 0,
    ProResFast = 1,
    ProResSmall = 2,
}

impl Kind {
    pub fn from_byte(b: u8) -> Option<Kind> {
        [Kind::Raw, Kind::ProResFast, Kind::ProResSmall].into_iter().find(|k| *k as u8 == b)
    }

    fn mode(self) -> Option<Mode> {
        match self {
            Kind::Raw => None,
            Kind::ProResFast => Some(Mode::Fast),
            Kind::ProResSmall => Some(Mode::Small),
        }
    }
}

impl From<Mode> for Kind {
    fn from(m: Mode) -> Kind {
        match m {
            Mode::Fast => Kind::ProResFast,
            Mode::Small => Kind::ProResSmall,
        }
    }
}

fn put_number(out: &mut Vec<u8>, mut v: usize) {
    while v >= 128 {
        out.push(v as u8 | 128);
        v >>= 7;
    }
    out.push(v as u8);
}

fn take_number(data: &mut &[u8]) -> Option<usize> {
    let mut v = 0u64;
    for shift in (0..35).step_by(7) {
        let (&b, rest) = data.split_first()?;
        *data = rest;
        v |= ((b & 127) as u64) << shift;
        if b & 128 == 0 {
            return usize::try_from(v).ok();
        }
    }
    None
}

/// 圧縮した結果。
pub struct Packed {
    pub kind: Kind,
    /// Rawなら空。元のデータをそのまま書く
    pub payload: Vec<u8>,
    /// 縮めたフレームと、読み解けずにそのまま入れたフレームの数
    pub frames: usize,
    pub skipped: usize,
}

/// `frames` は、`data` の中でフレームがありそうな位置（先頭と長さ）。重なりなく昇順に並んでいること。
///
/// 圧縮したらその場で解凍し、元と1バイトずつ比べる。違えば縮めずに入れる。
pub fn pack(data: &[u8], frames: &[(usize, usize)], mode: Mode) -> Packed {
    let raw = |skipped| Packed { kind: Kind::Raw, payload: Vec::new(), frames: 0, skipped };
    let mut parsed = Vec::with_capacity(frames.len());
    for &(at, len) in frames {
        let Some(size) = data.get(at..at + len).and_then(frame_size).filter(|&n| n <= len) else { continue };
        if let Some(f) = Frame::parse(&data[at..at + size]) {
            parsed.push((at, size, f));
        }
    }
    let skipped = frames.len() - parsed.len();
    if parsed.is_empty() {
        return raw(skipped);
    }

    let (mut payload, mut others): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
    let count = parsed.len();
    put_number(&mut payload, count);
    let mut end = 0;
    let mut session = Session::new(mode);
    let mut coder = Encoder::new();
    for (at, size, frame) in parsed {
        put_number(&mut payload, at - end);
        put_number(&mut payload, size);
        others.extend(&data[end..at]);
        end = at + size;
        session.encode(&mut coder, frame);
    }
    others.extend(&data[end..]);
    payload.extend(others);
    payload.extend(coder.finish());

    let kind = Kind::from(mode);
    if payload.len() >= data.len() || unpack(kind, &payload, data.len()).as_deref() != Some(data) {
        return raw(frames.len());
    }
    Packed { kind, payload, frames: count, skipped }
}

/// 壊れた入力ならNone。
pub fn unpack(kind: Kind, payload: &[u8], len: usize) -> Option<Vec<u8>> {
    if len > MAX_LEN {
        return None;
    }
    let Some(mode) = kind.mode() else {
        return (payload.len() == len).then(|| payload.to_vec());
    };
    let mut rest = payload;
    let count = take_number(&mut rest)?;
    let mut plan = Vec::new();
    let mut video = 0usize;
    let mut total = 0usize;
    for _ in 0..count {
        let (gap, size) = (take_number(&mut rest)?, take_number(&mut rest)?);
        plan.push((gap, size));
        video += size;
        total += gap + size;
        if total > len {
            return None;
        }
    }
    let others = rest.get(..len - video)?;
    let mut coder = Decoder::new(&rest[len - video..])?;
    let mut session = Session::new(mode);
    let mut out = Vec::with_capacity(len);
    let mut used = 0;
    for (gap, size) in plan {
        out.extend(&others[used..used + gap]);
        used += gap;
        let start = out.len();
        session.decode(&mut coder, &mut out, size)?;
        if out.len() - start != size || coder.overrun() {
            return None;
        }
    }
    out.extend(&others[used..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_round_trip() {
        for v in [0, 1, 127, 128, 16_383, 16_384, MAX_LEN, u32::MAX as usize] {
            let mut out = Vec::new();
            put_number(&mut out, v);
            assert_eq!(take_number(&mut &out[..]), Some(v));
        }
        assert_eq!(take_number(&mut &[128, 128][..]), None);
        assert_eq!(take_number(&mut &[255; 9][..]), None);
    }
}
