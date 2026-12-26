//! チャンク1つ分の圧縮と解凍。ファイルの読み書きはしない。
//!
//! ProResのチャンクの中身は、次の順に並べる。
//!
//! 1. フレーム数
//! 2. フレームごとの「直前にある、映像以外のバイト数」と「フレームの長さ」
//! 3. 映像以外のバイト（音声や、読み解けなかったフレーム）
//! 4. エントロピー符号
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
    let (mut plan, mut others): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
    let (mut count, mut end) = (0, 0);
    let mut session = Session::new(mode);
    let mut coder = Encoder::new();
    for &(at, len) in frames {
        let Some(size) = data.get(at..at + len).and_then(frame_size).filter(|&n| n <= len) else { continue };
        let Some(frame) = Frame::parse(&data[at..at + size]) else { continue };
        put_number(&mut plan, at - end);
        put_number(&mut plan, size);
        others.extend(&data[end..at]);
        end = at + size;
        count += 1;
        session.encode(&mut coder, frame);
    }
    let skipped = frames.len() - count;
    if count == 0 {
        return raw(skipped);
    }
    drop(session);
    others.extend(&data[end..]);
    let mut payload = Vec::new();
    put_number(&mut payload, count);
    payload.extend(plan);
    payload.extend(others);
    payload.extend(coder.finish());

    let kind = Kind::from(mode);
    let mut rest = data;
    let same = unpack_to(kind, &payload, data.len(), &mut |part| match rest.strip_prefix(part) {
        Some(r) => {
            rest = r;
            true
        }
        None => false,
    });
    if payload.len() >= data.len() || same.is_none() || !rest.is_empty() {
        return raw(frames.len());
    }
    Packed { kind, payload, frames: count, skipped }
}

/// 壊れた入力ならNone。
pub fn unpack(kind: Kind, payload: &[u8], len: usize) -> Option<Vec<u8>> {
    if len > MAX_LEN {
        return None;
    }
    let mut out = Vec::with_capacity(len);
    unpack_to(kind, payload, len, &mut |part| {
        out.extend(part);
        true
    })?;
    Some(out)
}

/// 解凍したものを、少しずつ `sink` に渡す。壊れているか、`sink` がfalseを返したらNone。
fn unpack_to(kind: Kind, payload: &[u8], len: usize, sink: &mut dyn FnMut(&[u8]) -> bool) -> Option<()> {
    let Some(mode) = kind.mode() else {
        return (payload.len() == len && sink(payload)).then_some(());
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
    let mut others = rest.get(..len - video)?;
    let mut coder = Decoder::new(&rest[len - video..])?;
    let mut session = Session::new(mode);
    let mut frame = Vec::new();
    for (gap, size) in plan {
        let (before, after) = others.split_at_checked(gap)?;
        others = after;
        frame.clear();
        session.decode(&mut coder, &mut frame, size)?;
        if frame.len() != size || coder.overrun() || !sink(before) || !sink(&frame) {
            return None;
        }
    }
    sink(others).then_some(())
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
