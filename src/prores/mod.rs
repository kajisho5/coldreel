//! ProResのビットストリーム（SMPTE RDD 36）から係数を取り出し、同じバイト列へ組み直す。
//!
//! 画素までは復号しない。最後の可変長符号だけを解くので、画質には影響しない。

mod bits;
mod tables;

use bits::{BitReader, BitWriter, read_code};
use tables::{DC, FIRST_DC, LEVEL, RUN};
pub use tables::{SCAN_INTERLACED, SCAN_PROGRESSIVE};

/// 1ブロックの係数。行×8＋列の順。
pub type Block = [i16; 64];
pub const ZERO_BLOCK: Block = [0; 64];

/// 扱うマクロブロック数の上限（8192×8192画素まで）。これより大きいフレームは縮めずに入れる。
/// 壊れたファイルや悪意のあるファイルで、メモリを使いすぎないための制限。
const MAX_MACROBLOCKS: usize = 512 * 512;

pub struct Plane {
    /// 幅と高さ（ブロック単位）
    pub w: usize,
    pub h: usize,
    pub blocks: Vec<Block>,
}

/// スライスの位置と大きさ（マクロブロック単位）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Place {
    pub x: usize,
    pub y: usize,
    pub width: usize,
}

#[derive(Clone, Default)]
pub struct Slice {
    /// 量子化の値
    pub q: u8,
    /// スライスヘッダーの、仕様にない追加分
    pub extra: Vec<u8>,
    /// 輝度・Cb・Crの後ろに付いていた、余分な0のバイト数
    pub pad: [u32; 3],
    /// アルファの符号。解かずにそのまま持つ
    pub alpha: Vec<u8>,
}

pub struct Picture {
    pub header: Vec<u8>,
    pub shape: Shape,
    pub planes: [Plane; 3],
    pub places: Vec<Place>,
    pub slices: Vec<Slice>,
}

/// 係数の並び方を決める情報。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    pub mb_w: usize,
    pub mb_h: usize,
    /// 4:4:4か（偽なら4:2:2）
    pub full_chroma: bool,
    pub interlaced: bool,
    pub alpha: bool,
}

impl Shape {
    fn blocks_per_mb(&self, comp: usize) -> usize {
        if comp == 0 || self.full_chroma { 4 } else { 2 }
    }

    pub fn scan(&self) -> &'static [u8; 64] {
        if self.interlaced { &SCAN_INTERLACED } else { &SCAN_PROGRESSIVE }
    }
}

pub struct Frame {
    /// フレームの長さ・識別子・フレームヘッダー
    pub header: Vec<u8>,
    pub pictures: Vec<Picture>,
    /// 最後の映像より後ろの詰め物
    pub tail: Vec<u8>,
}

fn be16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn be32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?) as usize)
}

/// `data` の先頭がProResのフレームらしければ、その長さを返す。
pub fn frame_size(data: &[u8]) -> Option<usize> {
    let size = be32(data, 0)?;
    let header = be16(data, 8)?;
    let plausible = data.get(4..8)? == b"icpf" && (20..=148).contains(&header) && size > header + 16;
    plausible.then_some(size)
}

/// フレームヘッダー（長さと識別子を含む）から、映像ごとの並び方を求める。
pub fn shapes(header: &[u8]) -> Option<Vec<Shape>> {
    let h = header.get(8..)?;
    let (width, height) = (be16(h, 8)?, be16(h, 10)?);
    let flags = *h.get(12)?;
    let full_chroma = match flags >> 6 {
        2 => false,
        3 => true,
        _ => return None,
    };
    let alpha = h.get(17)? & 15 != 0;
    let fields: &[usize] = match flags >> 2 & 3 {
        0 => &[height],
        1 => &[height.div_ceil(2), height / 2],
        2 => &[height / 2, height.div_ceil(2)],
        _ => return None,
    };
    let interlaced = fields.len() == 2;
    fields
        .iter()
        .map(|&lines| {
            let s = Shape { mb_w: width.div_ceil(16), mb_h: lines.div_ceil(16), full_chroma, interlaced, alpha };
            let n = s.mb_w * s.mb_h;
            (n > 0 && n <= MAX_MACROBLOCKS).then_some(s)
        })
        .collect()
}

/// 量子化の表（輝度・色差）。ヘッダーになければすべて4。
pub fn quant_tables(header: &[u8]) -> [[u8; 64]; 2] {
    let h = header.get(8..).unwrap_or(&[]);
    let flags = h.get(19).copied().unwrap_or(0);
    let mut tables = [[4u8; 64]; 2];
    let mut at = 20;
    let mut next = || {
        let t: Option<[u8; 64]> = h.get(at..at + 64).and_then(|t| t.try_into().ok());
        at += 64;
        t.map(|t| t.map(|v| v.max(1)))
    };
    if flags & 2 != 0
        && let Some(t) = next()
    {
        tables = [t, t];
    }
    if flags & 1 != 0
        && let Some(t) = next()
    {
        tables[1] = t;
    }
    tables
}

/// 映像ヘッダーが指定するスライスの幅で、画面を端から区切る。
pub fn places(shape: &Shape, picture_header: &[u8]) -> Option<Vec<Place>> {
    let widest = 1 << (picture_header.get(7)? >> 4 & 3);
    let mut out = Vec::new();
    for y in 0..shape.mb_h {
        let (mut x, mut width) = (0, widest);
        while x < shape.mb_w {
            while shape.mb_w - x < width {
                width >>= 1;
            }
            out.push(Place { x, y, width });
            x += width;
        }
    }
    Some(out)
}

pub fn empty_planes(s: &Shape) -> [Plane; 3] {
    [0, 1, 2].map(|c| {
        let w = if s.blocks_per_mb(c) == 4 { s.mb_w * 2 } else { s.mb_w };
        let h = s.mb_h * 2;
        Plane { w, h, blocks: vec![ZERO_BLOCK; w * h] }
    })
}

/// スライス内のブロックが、面のどこにあるか。戻り値はブロック数。
fn block_positions(s: &Shape, comp: usize, p: &Place, plane_w: usize, out: &mut [usize; 32]) -> usize {
    let per_mb = s.blocks_per_mb(comp);
    let n = p.width * per_mb;
    for (i, slot) in out[..n].iter_mut().enumerate() {
        let (mb, k) = (p.x + i / per_mb, i % per_mb);
        let (x, y) = match (comp, per_mb) {
            (0, _) => (mb * 2 + (k & 1), k >> 1),
            (_, 2) => (mb, k),
            _ => (mb * 2 + (k >> 1), k & 1), // 4:4:4の色差は縦に先に進む
        };
        *slot = (p.y * 2 + y) * plane_w + x;
    }
    n
}

/// 1スライスの1成分を解き、末尾の余分なバイト数を返す。
fn read_component(data: &[u8], blocks: &mut [Block], at: &[usize], scan: &[u8; 64]) -> Option<u32> {
    let n = at.len();
    let mut r = BitReader::new(data);
    let (first, len) = read_code(r.window(), FIRST_DC)?;
    r.skip(len);
    let mut dc = (first >> 1) as i32 ^ -((first & 1) as i32);
    blocks[at[0]][0] = i16::try_from(dc).ok()?;
    let (mut code, mut sign) = (5u32, 0i32);
    for &b in &at[1..] {
        let len;
        (code, len) = read_code(r.window(), DC[code.min(6) as usize])?;
        r.skip(len);
        sign = if code == 0 { 0 } else { sign ^ -((code & 1) as i32) };
        dc += ((code.div_ceil(2)) as i32 ^ sign) - sign;
        blocks[b][0] = i16::try_from(dc).ok()?;
    }
    let shift = n.trailing_zeros();
    let (mut run, mut level, mut pos) = (4u32, 2u32, n - 1);
    loop {
        let mut w = r.window();
        if w >> 40 == 0 {
            // 24個以上の0で始まる符号はない。ここから先は詰め物でなければならない
            break if r.rest_is_zero() { Some(()) } else { None };
        }
        let (v, len) = read_code(w, RUN[run.min(15) as usize])?;
        run = v;
        r.skip(len);
        w = if len > 16 { r.window() } else { w << len };
        pos += run as usize + 1;
        if pos >= n * 64 {
            break None;
        }
        let (v, len) = read_code(w, LEVEL[level.min(9) as usize])?;
        level = v + 1;
        let negative = (w << len) >> 63 != 0;
        r.skip(len + 1);
        let v = i16::try_from(level).ok()?;
        blocks[at[pos & (n - 1)]][scan[pos >> shift] as usize] = if negative { -v } else { v };
    }?;
    (!r.overrun()).then(|| r.bytes_left() as u32)
}

fn write_component(out: &mut Vec<u8>, blocks: &[Block], at: &[usize], scan: &[u8; 64]) {
    let mut w = BitWriter::new(out);
    let mut dc = blocks[at[0]][0] as i32;
    w.code((dc << 1 ^ dc >> 31) as u32, FIRST_DC);
    let (mut code, mut sign) = (5u32, 0i32);
    for &b in &at[1..] {
        let diff = blocks[b][0] as i32 - dc;
        dc += diff;
        let s = diff >> 31;
        let v = if diff == 0 { 0 } else { diff.unsigned_abs() * 2 - (s != sign) as u32 };
        w.code(v, DC[code.min(6) as usize]);
        code = v;
        sign = if v == 0 { 0 } else { s };
    }
    // 0でない係数の位置に印を付け、符号化する順（周波数が先、ブロックが後）に取り出す
    let shift = at.len().trailing_zeros();
    let mut marks = [0u64; 32];
    let mut values = [0i16; 2048];
    for (i, &b) in at.iter().enumerate() {
        let block = &blocks[b];
        for (k, &z) in scan.iter().enumerate().skip(1) {
            let (v, pos) = (block[z as usize & 63], (k << shift | i) & 2047);
            values[pos] = v;
            marks[pos >> 6] |= ((v != 0) as u64) << (pos & 63);
        }
    }
    let (mut run, mut level, mut next) = (4u32, 2u32, at.len() as u32);
    for (word, &marks) in marks.iter().enumerate() {
        let mut marks = marks;
        while marks != 0 {
            let pos = word as u32 * 64 + marks.trailing_zeros();
            marks &= marks - 1;
            let zeros = pos - next;
            next = pos + 1;
            w.code(zeros, RUN[run.min(15) as usize]);
            run = zeros;
            let v = values[pos as usize & 2047] as i32;
            let a = v.unsigned_abs();
            w.code(a - 1, LEVEL[level.min(9) as usize]);
            level = a;
            w.put((v < 0) as u32, 1);
        }
    }
    w.finish();
}

impl Picture {
    fn parse(data: &[u8], shape: Shape) -> Option<(Picture, usize)> {
        let header_len = (data.first()? >> 3) as usize;
        let size = be32(data, 1)?;
        let data = data.get(..size)?;
        if header_len < 8 {
            return None;
        }
        let header = data.get(..header_len)?.to_vec();
        let places = places(&shape, &header)?;
        let mut planes = empty_planes(&shape);
        let mut slices = Vec::with_capacity(places.len());
        let mut at = header_len + places.len() * 2;
        for (i, place) in places.iter().enumerate() {
            let len = be16(data, header_len + i * 2)?;
            slices.push(Slice::parse(data.get(at..at + len)?, &shape, place, &mut planes)?);
            at += len;
        }
        (at == size).then_some((Picture { header, shape, planes, places, slices }, size))
    }

    /// 書ける大きさ（16ビット）を超えたらNone。壊れた入力でだけ起きる。
    fn write(&self, out: &mut Vec<u8>, limit: usize) -> Option<()> {
        out.extend(&self.header);
        let table = out.len();
        out.resize(table + self.places.len() * 2, 0);
        for (i, (place, slice)) in self.places.iter().zip(&self.slices).enumerate() {
            let len = u16::try_from(slice.write(out, &self.shape, place, &self.planes)?).ok()?;
            out[table + i * 2..][..2].copy_from_slice(&len.to_be_bytes());
            if out.len() > limit {
                return None;
            }
        }
        Some(())
    }
}

impl Slice {
    fn parse(data: &[u8], shape: &Shape, place: &Place, planes: &mut [Plane; 3]) -> Option<Slice> {
        let fixed = if shape.alpha { 8 } else { 6 };
        let first = *data.first()?;
        let header_len = (first >> 3) as usize;
        if first & 7 != 0 || header_len < fixed {
            return None;
        }
        let extra = data.get(fixed..header_len)?.to_vec();
        let (y, cb) = (be16(data, 2)?, be16(data, 4)?);
        let cr = if shape.alpha { be16(data, 6)? } else { data.len().checked_sub(header_len + y + cb)? };
        let mut pad = [0; 3];
        let mut at = header_len;
        for (c, len) in [y, cb, cr].into_iter().enumerate() {
            let mut pos = [0; 32];
            let n = block_positions(shape, c, place, planes[c].w, &mut pos);
            pad[c] = read_component(data.get(at..at + len)?, &mut planes[c].blocks, &pos[..n], shape.scan())?;
            at += len;
        }
        Some(Slice { q: data[1], extra, pad, alpha: data[at..].to_vec() })
    }

    fn write(&self, out: &mut Vec<u8>, shape: &Shape, place: &Place, planes: &[Plane; 3]) -> Option<usize> {
        let start = out.len();
        let fixed = if shape.alpha { 8 } else { 6 };
        out.push(u8::try_from((fixed + self.extra.len()) << 3).ok()?);
        out.push(self.q);
        out.resize(start + fixed, 0);
        out.extend(&self.extra);
        for (c, plane) in planes.iter().enumerate() {
            let mut pos = [0; 32];
            let n = block_positions(shape, c, place, plane.w, &mut pos);
            let from = out.len();
            write_component(out, &plane.blocks, &pos[..n], shape.scan());
            out.resize(out.len() + self.pad[c] as usize, 0);
            let len = u16::try_from(out.len() - from).ok()?;
            if c < 2 || shape.alpha {
                out[start + 2 + c * 2..][..2].copy_from_slice(&len.to_be_bytes());
            }
        }
        out.extend(&self.alpha);
        Some(out.len() - start)
    }
}

impl Frame {
    /// `data` はちょうど1フレーム分。読み解けない部分が少しでもあればNone。
    pub fn parse(data: &[u8]) -> Option<Frame> {
        let header_len = 8 + be16(data, 8)?;
        let header = data.get(..header_len)?.to_vec();
        let mut at = header_len;
        let mut pictures = Vec::new();
        for shape in shapes(&header)? {
            let (p, size) = Picture::parse(data.get(at..)?, shape)?;
            pictures.push(p);
            at += size;
        }
        // 詰め物の長さは16ビットで記録する
        let tail = data[at..].to_vec();
        (tail.len() <= 65_535).then_some(Frame { header, pictures, tail })
    }

    /// `limit` を超える長さになったらNone。
    pub fn write(&self, out: &mut Vec<u8>, limit: usize) -> Option<()> {
        out.extend(&self.header);
        for p in &self.pictures {
            p.write(out, limit)?;
        }
        out.extend(&self.tail);
        (out.len() <= limit).then_some(())
    }
}
