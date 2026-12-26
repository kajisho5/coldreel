//! 「高圧縮」の予測。多くの文脈の確率を、当たり具合を学びながら混ぜる。

use super::*;

/// ロジスティック関数の、128刻みの値（12ビット）。
const KNOTS: [u32; 33] = [
    1, 2, 3, 6, 10, 16, 27, 45, 73, 120, 194, 310, 488, 747, 1101, 1546, 2047, 2549, 2994, 3348, 3607, 3785, 3901,
    3975, 4022, 4050, 4068, 4079, 4085, 4089, 4092, 4093, 4094,
];

const fn squash_table() -> [u16; 4096] {
    let mut t = [0; 4096];
    let mut i = 0;
    while i < 4096 {
        let (a, f) = (i >> 7, (i & 127) as u32);
        let v = (KNOTS[a] * (128 - f) + KNOTS[a + 1] * f) >> 3;
        t[i] = if v < 32 {
            32
        } else if v > 65503 {
            65503
        } else {
            v as u16
        };
        i += 1;
    }
    t
}

/// `squash` の逆。
const fn stretch_table() -> [i16; 4096] {
    let mut t = [2047; 4096];
    let (mut x, mut p) = (0, 0);
    while x < 4096 {
        while p <= SQUASH[x] as usize >> 4 {
            t[p] = x as i16 - 2048;
            p += 1;
        }
        x += 1;
    }
    t
}

static SQUASH: [u16; 4096] = squash_table();
static STRETCH: [i16; 4096] = stretch_table();

#[inline(always)]
fn squash(x: i32) -> u32 {
    clamp_p(SQUASH[(x.clamp(-2048, 2047) + 2048) as usize] as u32, 24)
}

/// 混ぜる重み（8192倍）。最後の1つは、文脈によらない偏りに使う。
///
/// 16ビットの範囲で計算する（8個ずつまとめて計算できて速い）。
#[derive(Clone, Copy)]
struct Weights<const N: usize>([i16; N]);

impl<const N: usize> Weights<N> {
    const START: Self = {
        let mut w = [2292; N];
        w[N - 1] = 0;
        Weights(w)
    };

    #[inline(always)]
    fn dot(&self, x: &[i16; N]) -> i32 {
        let sum: i32 = x.iter().zip(&self.0).map(|(&x, &w)| x as i32 * w as i32).sum();
        sum >> 13
    }

    #[inline(always)]
    fn learn(&mut self, x: &[i16; N], bit: u32, p: u32) {
        let err = (((bit << 16) as i32 - p as i32) * 3) >> 6;
        let mut w = self.0;
        for (w, &x) in w.iter_mut().zip(x) {
            *w = w.saturating_add(((x as i32 * err + (1 << 13)) >> 14) as i16);
        }
        self.0 = w;
    }
}

/// N−1個の文脈の確率の表と、2組の重み。
struct Mixer<const N: usize> {
    /// 文脈ごとに、判断の段階の数だけ確率を並べたもの
    counters: Vec<Counter>,
    offsets: [usize; N],
    by_step: Vec<Weights<N>>,
    by_place: Vec<Weights<N>>,
}

impl<const N: usize> Mixer<N> {
    /// `sizes` は、各文脈の種類の数。最後は偏りの分なので0。
    fn new(sizes: [usize; N], by_step: usize, by_place: usize) -> Self {
        let mut offsets = [0; N];
        let mut total = 0;
        for (o, n) in offsets.iter_mut().zip(sizes) {
            *o = total;
            total += n;
        }
        Mixer {
            counters: vec![Counter::HALF; total],
            offsets,
            by_step: vec![Weights::START; by_step],
            by_place: vec![Weights::START; by_place],
        }
    }

    #[inline(always)]
    fn bit<C: BitCoder>(&mut self, c: &mut C, ctx: &[usize; N], step: usize, place: usize, bit: u32) -> u32 {
        let mut x = [256i16; N];
        let at: [usize; N] = std::array::from_fn(|i| self.offsets[i] + ctx[i]);
        for (x, &at) in x[..N - 1].iter_mut().zip(&at) {
            *x = STRETCH[(self.counters[at].p() >> 4) as usize];
        }
        let (w1, w2) = (&mut self.by_step[step], &mut self.by_place[place]);
        let (s1, s2) = (w1.dot(&x), w2.dot(&x));
        let bit = c.bit(bit, squash((s1 + s2) >> 1));
        w1.learn(&x, bit, squash(s1));
        w2.learn(&x, bit, squash(s2));
        for &at in &at[..N - 1] {
            self.counters[at].update(bit, 250);
        }
        bit
    }
}

/// 1つの値を符号化するときの、判断の段階の数。
const STEPS: usize = 40;
/// 高い周波数ほど大きい帯の番号。
const BAND: [usize; 15] = [0, 1, 2, 3, 4, 5, 5, 6, 6, 6, 7, 7, 7, 7, 7];
const AC: [usize; 12] = [2048, 2048, 1458, 2304, 2048, 2048, 1152, 2048, 2305, 4096, 4608, 0];
const DC: [usize; 8] = [32, 32, 512, 162, 128, 32, 512, 0];

pub struct Small {
    ac: Mixer<12>,
    dc: Mixer<8>,
    last: Mixer<8>,
    sign: Mixer<8>,
    dc_sign: Flags,
}

impl Small {
    pub fn new() -> Self {
        Small {
            ac: Mixer::new(AC.map(|n| n * STEPS), 2 * STEPS, 40 * STEPS),
            dc: Mixer::new(DC.map(|n| n * STEPS), 2 * STEPS, 2 * STEPS),
            last: Mixer::new([2048, 2048, 4096, 1024, 1024, 1024, 64, 0].map(|n| n * 2), 128, 128),
            sign: Mixer::new([1728, 576, 576, 729, 72, 648, 3, 0], 8, 81),
            dc_sign: Flags::new(27),
        }
    }

    fn last<C: BitCoder>(&mut self, c: &mut C, s: &Site, last: usize) -> usize {
        let (l, u) = (s.seen_left.last as usize, s.seen_up.last as usize);
        let (around, before) = ((l + u).div_ceil(2), if s.prev.is_some() { s.seen_prev.last as usize } else { 0 });
        let base = [around / 2, before / 2, around / 8 * 8 + before / 8, l / 4, u / 4, s.q.min(15) as usize, 0, 0];
        let mut n = 1usize;
        for j in (0..6).rev() {
            let ctx = base.map(|b| (b * 64 + n) * 2 + s.chroma);
            let at = n + 64 * s.chroma;
            n = n << 1 | self.last.bit(c, &ctx, at, at, (last >> j & 1) as u32) as usize;
        }
        n - 64
    }
}

/// 大きさを「2進数のけた数（1ずつ数える）＋残りのけた」に分けて符号化する。
#[inline(always)]
fn magnitude<C: BitCoder, const N: usize>(
    m: &mut Mixer<N>,
    c: &mut C,
    ctx: [usize; N],
    set: usize,
    place: usize,
    nonzero: bool,
    v: u32,
) -> u32 {
    let ctx = ctx.map(|x| x * STEPS);
    let mut step = |n: usize, bit: u32| m.bit(c, &ctx.map(|x| x + n), set * STEPS + n, place * STEPS + n, bit);
    let digits = 32 - v.leading_zeros();
    let mut k = nonzero as u32;
    while k < 17 && step(k as usize, (digits > k) as u32) != 0 {
        k += 1;
    }
    if k < 2 {
        return k;
    }
    let mut r = 1;
    for j in (0..k - 1).rev() {
        let n = match k - 2 - j {
            0 => 15 + k.min(9),
            1 => 22 + k.min(8),
            _ => 31 + j.min(8),
        };
        r = r << 1 | step(n as usize, v >> j & 1);
    }
    r
}

/// 正・負・ゼロ
#[inline(always)]
fn sign3(v: i32) -> usize {
    (v > 0) as usize + 2 * (v < 0) as usize
}

impl BlockModel for Small {
    fn block<C: BitCoder>(&mut self, c: &mut C, s: &Site, known: &Block) -> (Block, Seen) {
        let mut cur = ZERO_BLOCK;
        let guess = DcGuess::new(s);
        let first = guess.first() as i16 as i32;
        let last = if C::DECODING { 0 } else { last_nonzero(known, s.scan) };
        let last = self.last(c, s, last);
        let mut edges = Edges::new(s);
        edges.settle(s.edges, 0, first);

        // 前のフレームは、DCの予測が当たっている場所ほど重く見る
        let weight = if guess.miss[1] < guess.miss[0] { 5 } else { 3 };
        let ch = s.chroma;
        let mut sizes = [0u32; 100];
        let (mut count, mut total) = (0u32, 0u32);
        for k in (1..=last).rev() {
            let z = (s.scan[k] & 63) as usize;
            let (fx, fy) = (z & 7, z >> 3);
            let g = fy * 10 + fx;
            // 以下の大きさは4倍した値
            let scaled = |n: Near| (n.block[z].unsigned_abs() as u32 * n.ratio) >> 6;
            let inside = (sizes[g + 1] + sizes[g + 10]) * 2 + sizes[g + 11] + sizes[g + 2] + sizes[g + 20];
            let around = (scaled(s.left) * 3 + scaled(s.up) * 3 + scaled(s.up_left) + scaled(s.up_right)) / 8;
            let before = s.prev.map_or(around, scaled);
            let cross = s.cross[z].unsigned_abs() as u32 * 4;
            let all = (around * 2 + before * weight + inside * 6) / 14;
            let band = BAND[fx + fy];
            let spot = ch * 64 + z;
            let by_row = edges.row[fy].saturating_mul(4) / s.edges.row[z] as i32;
            let by_col = edges.col[fx].saturating_mul(4) / s.edges.col[z] as i32;
            // 前のフレームでは、まだ符号化していない右と下も見える
            let ahead = s.prev.and_then(|p| {
                let there = [s.prev_right, s.prev_down];
                let n = there.iter().flatten().count() as u32;
                let sum: u32 = there.iter().flatten().map(|b| b[z].unsigned_abs() as u32).sum();
                (n > 0).then(|| (sum * p.ratio / n) >> 6)
            });
            let edge = if fx <= fy { by_row } else { by_col }.unsigned_abs();
            let ctx = [
                spot * 16 + level16(inside * 2),
                spot * 16 + level16(around),
                (level9(inside * 2) * 9 + level9(around)) * 9 + level9(before) + 729 * ch,
                ((ch * 8 + band) * 16 + level16(before)) * 9 + level9(cross),
                spot * 16 + level16(all * 2),
                ((last - k).min(7) * 8 + band) * 16 + level16(all) + 1024 * ch,
                spot * 9 + level9(cross),
                spot * 16 + level16(edge),
                ahead.map_or(2304, |a| ((ch * 8 + band) * 16 + level16(a)) * 9 + level9(before)),
                (count.min(15) as usize * 8 + band) * 16 + level16(total * 4 / (count + 1)) + 2048 * ch,
                (s.q.min(31) as usize * 8 + band) * 9 + level9(all * 2) + 2304 * ch,
                0,
            ];
            let v = known[z] as i32;
            let place = band + 8 * (level9(all) / 2);
            let size = magnitude(&mut self.ac, c, ctx, ch, place, k == last, v.unsigned_abs());
            if size == 0 {
                continue;
            }
            sizes[g] = size;
            count += 1;
            total = total.saturating_add(size);

            let prev = s.prev.map_or(0, |p| p.block[z] as i32);
            let lean = |v: i32| {
                let a = v.unsigned_abs();
                let n = (a / (size * 2)).min(3) as usize + (a > 1) as usize;
                if v < 0 { 4 - n } else { 4 + n }
            };
            let (row, col) = (lean(by_row), lean(by_col));
            let close = match prev.unsigned_abs().abs_diff(size) {
                0 => 2,
                d if d <= size / 4 => 1,
                _ => 0,
            };
            let other = s.cross[z] as i32;
            let ctx = [
                z * 27 + sign3(prev) * 9 + sign3(s.left.block[z] as i32) * 3 + sign3(s.up.block[z] as i32),
                z * 9 + row,
                z * 9 + col,
                ((row * 9 + col) * 3 + sign3(prev)) * 3 + close,
                (sign3(prev) * 3 + close) * 8 + band,
                ((s.comp * 3 + sign3(other)) * 9 + level9(cross)) * 8 + band,
                s.comp,
                0,
            ];
            let negative = self.sign.bit(c, &ctx, band, row * 9 + col, (v < 0) as u32) != 0;
            let v = if negative { -(size as i32) } else { size as i32 };
            cur[z] = v as i16;
            edges.settle(s.edges, z, v);
        }

        let by_edge = edges.dc(s, first);
        let best = guess.best(by_edge);
        let by_edge = by_edge.unwrap_or(guess.around);
        let near = guess.miss.into_iter().min().unwrap_or(0) as u32;
        let split = ((by_edge - guess.around).unsigned_abs() + (by_edge - guess.before).unsigned_abs()) * 2;
        let (miss, spread) = (level16(near), level16(guess.spread));
        let ctx = [
            miss + 16 * ch,
            spread + 16 * ch,
            miss * 16 + spread + 256 * ch,
            level9(split) * 9 + level9(near) + 81 * ch,
            level16(near * 2)
                + 16 * (guess.miss[1] < guess.miss[0]) as usize
                + 32 * (guess.miss[2] < guess.miss[0]) as usize
                + 64 * ch,
            level16(split) + 16 * ch,
            last / 4 * 16 + miss + 256 * ch,
            0,
        ];
        let diff = known[0] as i32 - best;
        let size = magnitude(&mut self.dc, c, ctx, ch, ch, false, diff.unsigned_abs()) as i32;
        let diff = if size == 0 {
            0
        } else {
            let side = |v: i32| (v > best) as usize + 2 * (v < best) as usize;
            let ctx = (side(guess.around) * 3 + side(guess.before)) * 3 + side(by_edge);
            if self.dc_sign.bit(c, ctx, (diff < 0) as u32) != 0 { -size } else { size }
        };
        cur[0] = (best + diff) as i16;
        (cur, Seen { last: last as u8, same: false, miss: guess.seen(cur[0] as i32, by_edge) })
    }
}
