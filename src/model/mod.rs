//! 係数を、まわりの値から予測しながら符号化する。
//!
//! 圧縮と解凍は同じ関数を通る（[`BitCoder`] が向きを決める）。片方だけを直して食い違うことを防ぐため。

mod fast;
mod small;

use crate::coder::{BitCoder, Cdf, Counter, clamp_p};
use crate::prores::{Block, Frame, Picture, Plane, Slice, ZERO_BLOCK, empty_planes, places, quant_tables, shapes};

/// 圧縮の方式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// 高速
    Fast,
    /// 高圧縮
    Small,
}

/// 量子化の値の比（256倍）の上限。極端な比でも計算が桁あふれしないようにする。
const MAX_RATIO: u32 = 4096;

/// まわりのブロック。`ratio` を掛けて256で割ると、いまのブロックの量子化の単位になる。
#[derive(Clone, Copy)]
struct Near<'a> {
    block: &'a Block,
    ratio: u32,
}

const NOWHERE: Near = Near { block: &ZERO_BLOCK, ratio: 0 };

impl Near<'_> {
    #[inline(always)]
    fn dc(&self) -> i32 {
        (self.block[0] as i32 * self.ratio as i32 + 128) >> 8
    }
}

/// 符号化が済んだブロックについて、次の予測のために覚えておく値。
#[derive(Clone, Copy, Default)]
struct Seen {
    /// 走査順で最後の、0でない係数の位置
    last: u8,
    /// 前のフレームと同じだったか
    same: bool,
    /// DCの予測の外れ：まわりから、前のフレームから、境目から
    miss: [i32; 3],
}

/// 1ブロックを予測するための材料。
struct Site<'a> {
    left: Near<'a>,
    up: Near<'a>,
    up_left: Near<'a>,
    up_right: Near<'a>,
    prev: Option<Near<'a>>,
    /// 前のフレームの右隣と下隣（あれば）
    prev_right: Option<&'a Block>,
    prev_down: Option<&'a Block>,
    /// 同じ場所の、先に符号化した成分（Cbには輝度、CrにはCb）
    cross: &'a Block,
    seen_left: Seen,
    seen_up: Seen,
    seen_prev: Seen,
    /// 0:輝度 1:色差
    chroma: usize,
    comp: usize,
    q: u32,
    scan: &'a [u8; 64],
    edges: &'a EdgeWeights,
}

/// 8点DCTの、端の画素での各周波数の値（256倍）。量子化の表を掛けても16ビットに収まる。
const EDGE: [i16; 8] = [91, 126, 118, 106, 91, 71, 49, 25];

/// 端の値に量子化の表を掛けたもの。
struct EdgeWeights {
    row: [i16; 64],
    col: [i16; 64],
}

impl EdgeWeights {
    fn new(quant: &[u8; 64]) -> Self {
        EdgeWeights {
            row: std::array::from_fn(|z| EDGE[z & 7] * quant[z] as i16),
            col: std::array::from_fn(|z| EDGE[z >> 3] * quant[z] as i16),
        }
    }
}

/// 隣のブロックとの境目がなめらかにつながると仮定し、まだ分からない係数の見込みを出す。
///
/// 左（上）のブロックの端の値から、いまのブロックの分かっている係数の分を引いていく。
/// 残りが、これから符号化する係数の見込みになる。
struct Edges {
    row: [i32; 8],
    col: [i32; 8],
}

impl Edges {
    #[inline(always)]
    fn new(s: &Site) -> Self {
        let (mut row, mut col) = ([0i32; 8], [0i32; 8]);
        if s.left.ratio > 0 {
            for (r, sum) in row.iter_mut().enumerate() {
                let (b, w) = (&s.left.block[r * 8..r * 8 + 8], &s.edges.row[r * 8..r * 8 + 8]);
                let mut e = 0i32;
                for t in (0..8).step_by(2) {
                    e = e.wrapping_add(b[t] as i32 * w[t] as i32).wrapping_sub(b[t + 1] as i32 * w[t + 1] as i32);
                }
                *sum = ((e as i64 * s.left.ratio as i64) >> 8) as i32;
            }
        }
        if s.up.ratio > 0 {
            for t in 0..8 {
                let (b, w) = (&s.up.block[t * 8..t * 8 + 8], &s.edges.col[t * 8..t * 8 + 8]);
                for (sum, (&b, &w)) in col.iter_mut().zip(b.iter().zip(w)) {
                    let v = b as i32 * w as i32;
                    *sum = if t & 1 == 0 { sum.wrapping_add(v) } else { sum.wrapping_sub(v) };
                }
            }
            for sum in &mut col {
                *sum = ((*sum as i64 * s.up.ratio as i64) >> 8) as i32;
            }
        }
        Edges { row, col }
    }

    /// 位置 `z` の係数が `v` だと分かった。
    #[inline(always)]
    fn settle(&mut self, w: &EdgeWeights, z: usize, v: i32) {
        self.row[z >> 3] = self.row[z >> 3].wrapping_sub(v.wrapping_mul(w.row[z] as i32));
        self.col[z & 7] = self.col[z & 7].wrapping_sub(v.wrapping_mul(w.col[z] as i32));
    }

    /// 仮に置いていたDC `guess` を取り消し、境目から求め直す。隣がなければNone。
    #[inline(always)]
    fn dc(&self, s: &Site, guess: i32) -> Option<i32> {
        let w = s.edges.row[0] as i64;
        let (mut e, mut n) = (0i64, 0i64);
        for (sum, near) in [(self.row[0], s.left), (self.col[0], s.up)] {
            if near.ratio > 0 {
                e += sum as i64 + guess as i64 * w;
                n += 1;
            }
        }
        (n > 0).then(|| (2 * e + n * w).div_euclid(2 * n * w) as i32)
    }
}

/// DCの予測3種類と、直前までの外れ方。
struct DcGuess {
    around: i32,
    before: i32,
    miss: [i32; 3],
    /// まわりのDCのばらつき
    spread: u32,
    has_prev: bool,
}

impl DcGuess {
    #[inline(always)]
    fn new(s: &Site) -> Self {
        let (l, u, ul) = (s.left.dc(), s.up.dc(), s.up_left.dc());
        let around = if s.left.ratio == 0 {
            u
        } else if s.up.ratio == 0 {
            l
        } else if ul >= l.max(u) {
            l.min(u)
        } else if ul <= l.min(u) {
            l.max(u)
        } else {
            l + u - ul
        };
        DcGuess {
            around,
            before: s.prev.map_or(around, |p| p.dc()),
            miss: std::array::from_fn(|i| s.seen_left.miss[i].saturating_add(s.seen_up.miss[i])),
            spread: (l - ul).unsigned_abs() + (u - ul).unsigned_abs(),
            has_prev: s.prev.is_some(),
        }
    }

    /// ACを符号化する間、DCの代わりに置く値。
    #[inline(always)]
    fn first(&self) -> i32 {
        if self.has_prev && self.miss[1] < self.miss[0] { self.before } else { self.around }
    }

    /// 境目からの予測も含めて、直前の外れが最も小さい予測を選ぶ。
    #[inline(always)]
    fn best(&self, edge: Option<i32>) -> i32 {
        let [around, before, by_edge] = self.miss;
        let dc = match edge {
            None => self.first(),
            Some(_) if self.has_prev && before <= around.min(by_edge) => self.before,
            Some(e) if by_edge <= around => e,
            Some(_) => self.around,
        };
        // 外れの大きさが16ビットに収まるように、DCの取りうる範囲へ丸める
        dc.clamp(i16::MIN as i32, i16::MAX as i32)
    }

    #[inline(always)]
    fn seen(&self, dc: i32, edge: i32) -> [i32; 3] {
        [self.around, self.before, edge].map(|g| (dc - g).abs().min(1 << 20))
    }
}

/// 大きさを、ほぼ対数の16段階に分ける。`x` は4倍した値。
#[inline(always)]
fn level16(x: u32) -> usize {
    if x < 4 {
        return (x > 0) as usize + (x > 2) as usize;
    }
    let l = 31 - x.leading_zeros();
    (((l - 2) * 2 + (x >> (l - 1) & 1)) as usize + 3).min(15)
}

/// 同じく9段階（0〜8）。
#[inline(always)]
fn level9(x: u32) -> usize {
    level16(x).div_ceil(2)
}

#[inline(always)]
fn last_nonzero(b: &Block, scan: &[u8; 64]) -> usize {
    (1..64).rev().find(|&k| b[scan[k] as usize] != 0).unwrap_or(0)
}

trait BlockModel {
    /// 圧縮では `known` を書いてそのまま返す。解凍では `known` は使わない。
    fn block<C: BitCoder>(&mut self, c: &mut C, s: &Site, known: &Block) -> (Block, Seen);
}

/// 文脈ごとの確率の表。量の少ない付属情報に使う。
struct Flags(Vec<Counter>);

impl Flags {
    fn new(n: usize) -> Self {
        Flags(vec![Counter::HALF; n])
    }

    #[inline(always)]
    fn bit<C: BitCoder>(&mut self, c: &mut C, ctx: usize, bit: u32) -> u32 {
        let s = &mut self.0[ctx];
        let bit = c.bit(bit, clamp_p(s.p(), 24));
        s.update(bit, 120);
        bit
    }

    /// `bits` ビットの数を、上の桁から順に。文脈を `1 << bits` 個使う。
    #[inline(always)]
    fn number<C: BitCoder>(&mut self, c: &mut C, ctx: usize, bits: u32, v: u32) -> u32 {
        let mut n = 1usize;
        for i in (0..bits).rev() {
            n = n << 1 | self.bit(c, ctx + n, v >> i & 1) as usize;
        }
        n as u32 - (1 << bits)
    }

    /// 長さつきのバイト列。`prev` と同じなら1ビットで済ませる。長さは16ビットまで。
    fn bytes<C: BitCoder>(&mut self, c: &mut C, ctx: usize, v: &mut Vec<u8>, prev: Option<&[u8]>) {
        if let Some(p) = prev
            && self.bit(c, ctx, (p == v.as_slice()) as u32) != 0
        {
            if C::DECODING {
                *v = p.to_vec();
            }
            return;
        }
        let hi = self.number(c, ctx + 256, 8, v.len() as u32 >> 8);
        let len = hi << 8 | self.number(c, ctx + 512, 8, v.len() as u32 & 255);
        for i in 0..len as usize {
            let b = self.number(c, ctx + 768, 8, v.get(i).copied().unwrap_or(0) as u32);
            if C::DECODING {
                v.push(b as u8);
            }
        }
    }
}

const BYTES: usize = 1024;
const F_FRAME: usize = 0;
const F_PICTURE: usize = F_FRAME + BYTES;
const F_EXTRA: usize = F_PICTURE + BYTES;
const F_ALPHA: usize = F_EXTRA + BYTES;
const F_Q_SAME: usize = F_ALPHA + BYTES;
const F_Q: usize = F_Q_SAME + 2;
const F_PAD: usize = F_Q + 8 * 256;
const F_PAD_SIZE: usize = F_PAD + 3;
const F_BLOCK_SAME: usize = F_PAD_SIZE + 512;
const F_COUNT: usize = F_BLOCK_SAME + 3 * 8;

/// 続きのフレームを予測するために持ち回る状態。チャンクの先頭で作り直す。
pub struct Session {
    flags: Flags,
    model: AnyModel,
    prev: Option<Frame>,
    seen: Vec<[Vec<Seen>; 3]>,
}

enum AnyModel {
    Fast(Box<fast::Fast>),
    Small(Box<small::Small>),
}

impl Session {
    pub fn new(mode: Mode) -> Self {
        let model = match mode {
            Mode::Fast => AnyModel::Fast(Box::new(fast::Fast::new())),
            Mode::Small => AnyModel::Small(Box::new(small::Small::new())),
        };
        Session { flags: Flags::new(F_COUNT), model, prev: None, seen: Vec::new() }
    }

    pub fn encode<C: BitCoder>(&mut self, c: &mut C, mut frame: Frame) {
        self.header(c, &mut frame);
        let quant = quant_tables(&frame.header);
        for (i, p) in frame.pictures.iter_mut().enumerate() {
            let prev = self.prev.as_ref().and_then(|f| Some(&f.pictures.get(i)?.header[..]));
            self.flags.bytes(c, F_PICTURE, &mut p.header, prev);
            self.picture(c, p, i, &quant);
        }
        self.prev = Some(frame);
    }

    /// 壊れた入力ならNone。`limit` は、この1フレームの元の長さ。
    pub fn decode<C: BitCoder>(&mut self, c: &mut C, out: &mut Vec<u8>, limit: usize) -> Option<()> {
        let mut frame = Frame { header: Vec::new(), pictures: Vec::new(), tail: Vec::new() };
        self.header(c, &mut frame);
        let quant = quant_tables(&frame.header);
        for (i, shape) in shapes(&frame.header)?.into_iter().enumerate() {
            let mut header = Vec::new();
            let prev = self.prev.as_ref().and_then(|f| Some(&f.pictures.get(i)?.header[..]));
            self.flags.bytes(c, F_PICTURE, &mut header, prev);
            let places = places(&shape, &header)?;
            // 1スライスは、長さの表の2バイトと合わせて11バイトより短くならない。
            // フレームの長さの割に大きすぎる画面は、壊れた入力とみなす
            if places.len() * 11 > limit {
                return None;
            }
            let slices = vec![Slice::default(); places.len()];
            let mut p = Picture { header, shape, planes: empty_planes(&shape), places, slices };
            self.picture(c, &mut p, i, &quant);
            frame.pictures.push(p);
        }
        frame.write(out, out.len() + limit)?;
        self.prev = Some(frame);
        Some(())
    }

    fn header<C: BitCoder>(&mut self, c: &mut C, f: &mut Frame) {
        let prev = self.prev.as_ref();
        self.flags.bytes(c, F_FRAME, &mut f.header, prev.map(|p| &p.header[..]));
        self.flags.bytes(c, F_FRAME, &mut f.tail, prev.map(|p| &p.tail[..]));
    }

    fn picture<C: BitCoder>(&mut self, c: &mut C, p: &mut Picture, index: usize, quant: &[[u8; 64]; 2]) {
        // 並び方が違うフレームは、予測の材料にできない
        let prev = self.prev.as_ref().and_then(|f| f.pictures.get(index));
        let prev = prev.filter(|q| q.shape == p.shape && q.places == p.places);
        if prev.is_none() || self.seen.len() <= index {
            self.seen.truncate(index);
            self.seen.push([0, 1, 2].map(|k| vec![Seen::default(); p.planes[k].blocks.len()]));
        }
        side_info(&mut self.flags, c, p, prev);
        let seen = &mut self.seen[index];
        match &mut self.model {
            AnyModel::Fast(m) => walk(m.as_mut(), &mut self.flags, c, p, prev, seen, quant),
            AnyModel::Small(m) => walk(m.as_mut(), &mut self.flags, c, p, prev, seen, quant),
        }
    }
}

/// スライスごとの量子化の値、詰め物の長さ、アルファなど。
fn side_info<C: BitCoder>(f: &mut Flags, c: &mut C, p: &mut Picture, prev: Option<&Picture>) {
    for i in 0..p.slices.len() {
        let (done, rest) = p.slices.split_at_mut(i);
        let (s, before) = (&mut rest[0], done.last());
        let near = before.map_or(4, |b| b.q);
        let guess = prev.map_or(near, |q| q.slices[i].q);
        s.q = if f.bit(c, F_Q_SAME + (near == guess) as usize, (s.q == guess) as u32) != 0 {
            guess
        } else {
            f.number(c, F_Q + 256 * (near.min(31) as usize / 4), 8, s.q as u32) as u8
        };
        for (k, pad) in s.pad.iter_mut().enumerate() {
            *pad = if f.bit(c, F_PAD + k, (*pad > 0) as u32) != 0 {
                let hi = f.number(c, F_PAD_SIZE, 8, *pad >> 8);
                hi << 8 | f.number(c, F_PAD_SIZE + 256, 8, *pad & 255)
            } else {
                0
            };
        }
        if p.shape.alpha {
            f.bytes(c, F_ALPHA, &mut s.alpha, prev.map(|q| &q.slices[i].alpha[..]));
            c.sync();
        }
        f.bytes(c, F_EXTRA, &mut s.extra, before.map(|b| &b.extra[..]));
    }
}

/// 符号の区切りを置く間隔（ブロックの段数）。広げると少し縮むが、メモリを使う。
const SYNC_ROWS: usize = 16;

/// マクロブロックごとの量子化の値。
fn quant_map(p: &Picture) -> Vec<u32> {
    let mut map = vec![1; p.shape.mb_w * p.shape.mb_h];
    for (s, at) in p.slices.iter().zip(&p.places) {
        map[at.y * p.shape.mb_w + at.x..][..at.width].fill(s.q.max(1) as u32);
    }
    map
}

fn walk<C: BitCoder, M: BlockModel>(
    model: &mut M,
    flags: &mut Flags,
    c: &mut C,
    p: &mut Picture,
    prev: Option<&Picture>,
    seen: &mut [Vec<Seen>; 3],
    quant: &[[u8; 64]; 2],
) {
    let (qs, prev_qs) = (quant_map(p), prev.map(quant_map));
    let (mb_w, scan) = (p.shape.mb_w, p.shape.scan());
    let edges = quant.map(|q| EdgeWeights::new(&q));
    for comp in 0..3 {
        let (done, rest) = p.planes.split_at_mut(comp);
        let plane: &mut Plane = &mut rest[0];
        let (w, h) = (plane.w, plane.h);
        let wide = (w != mb_w) as usize;
        let seen = &mut seen[comp];
        let prev_blocks = prev.map(|q| &q.planes[comp].blocks[..]);
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let mb = |x: usize, y: usize| (y >> 1) * mb_w + (x >> wide);
                let q = qs[mb(x, y)];
                let ratio = |q2: u32| if q2 == q { 256 } else { (q2 * 256 / q).min(MAX_RATIO) };
                let blocks = &plane.blocks[..];
                let near = |there: bool, back: usize, x2: usize, y2: usize| {
                    if there { Near { block: &blocks[i - back], ratio: ratio(qs[mb(x2, y2)]) } } else { NOWHERE }
                };
                let (l, u) = (x > 0, y > 0);
                let before = prev_blocks.map(|b| &b[i]);
                let site = Site {
                    left: near(l, 1, x.wrapping_sub(1), y),
                    up: near(u, w, x, y.wrapping_sub(1)),
                    up_left: near(l && u, w + 1, x.wrapping_sub(1), y.wrapping_sub(1)),
                    up_right: near(u && x + 1 < w, w.wrapping_sub(1), x + 1, y.wrapping_sub(1)),
                    prev: before.map(|block| Near { block, ratio: ratio(prev_qs.as_ref().map_or(q, |m| m[mb(x, y)])) }),
                    prev_right: prev_blocks.filter(|_| x + 1 < w).map(|b| &b[i + 1]),
                    prev_down: prev_blocks.filter(|_| y + 1 < h).map(|b| &b[i + w]),
                    cross: match comp {
                        0 => &ZERO_BLOCK,
                        1 => &done[0].blocks[y * done[0].w + if wide == 0 { x * 2 } else { x }],
                        _ => &done[1].blocks[i],
                    },
                    seen_left: if l { seen[i - 1] } else { Seen::default() },
                    seen_up: if u { seen[i - w] } else { Seen::default() },
                    seen_prev: if prev.is_some() { seen[i] } else { Seen::default() },
                    chroma: (comp > 0) as usize,
                    comp,
                    q,
                    scan,
                    edges: &edges[(comp > 0) as usize],
                };
                let known = if C::DECODING { ZERO_BLOCK } else { blocks[i] };
                if let Some(before) = before {
                    let ctx = site.seen_left.same as usize
                        + 2 * site.seen_up.same as usize
                        + 4 * site.seen_prev.same as usize;
                    if flags.bit(c, F_BLOCK_SAME + 8 * comp + ctx, (known == *before) as u32) != 0 {
                        seen[i] = Seen { same: true, ..site.seen_prev };
                        plane.blocks[i] = *before;
                        continue;
                    }
                }
                let (block, now) = model.block(c, &site, &known);
                seen[i] = now;
                plane.blocks[i] = block;
            }
            if y % SYNC_ROWS == SYNC_ROWS - 1 {
                c.sync();
            }
        }
    }
}
