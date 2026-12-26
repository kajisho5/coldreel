//! 「高速」の予測。2つの文脈の確率を平均する。

use super::*;

/// 速く動く確率と、ゆっくり動く確率の組。
#[derive(Clone, Copy)]
struct Pair(u16, u16);

const HALF: Pair = Pair(32768, 32768);

impl Pair {
    #[inline(always)]
    fn sum(self) -> u32 {
        self.0 as u32 + self.1 as u32
    }

    #[inline(always)]
    fn update(&mut self, bit: u32) {
        if bit != 0 {
            self.0 += (65535 - self.0) >> 4;
            self.1 += (65535 - self.1) >> 7;
        } else {
            self.0 -= self.0 >> 4;
            self.1 -= self.1 >> 7;
        }
    }
}

/// 1つの値を符号化するときの、判断の段階ごとの確率。
type Steps = [Pair; 32];

/// 表のうち、ACが使う範囲。その後ろをDCが使う。
const AC: usize = 2048;
const DC: usize = 512;

pub struct Fast {
    /// 周波数と、まわり全体の大きさ
    by_place: Vec<Steps>,
    /// ブロック内と、隣・前のフレームの大きさ
    by_size: Vec<Steps>,
    sign: Vec<Pair>,
    last: Flags,
    dc_sign: Flags,
    /// `level16` を表にしたもの
    level: [u8; 1024],
}

impl Fast {
    pub fn new() -> Self {
        Fast {
            by_place: vec![[HALF; 32]; AC + DC],
            by_size: vec![[HALF; 32]; AC + DC],
            sign: vec![HALF; 9 * 9 * 3 * 2 * 4],
            last: Flags::new(2 * 256 * 64),
            dc_sign: Flags::new(27),
            level: std::array::from_fn(|i| level16(i as u32) as u8),
        }
    }

    #[inline(always)]
    fn level(&self, x: u32) -> usize {
        self.level[x.min(1023) as usize] as usize
    }

    /// 大きさを「2進数のけた数（1ずつ数える）＋残りのけた」に分けて符号化する。
    /// 3けた目より下は予測できないので、そのまま並べる。
    #[inline(always)]
    fn magnitude<C: BitCoder>(&mut self, c: &mut C, a: usize, b: usize, nonzero: bool, v: u32) -> u32 {
        let (a, b) = (&mut self.by_place[a], &mut self.by_size[b]);
        let mut step = |n: usize, bit: u32| {
            let (x, y) = (&mut a[n & 31], &mut b[n & 31]);
            let bit = c.bit(bit, clamp_p((x.sum() + y.sum()) >> 2, 64));
            x.update(bit);
            y.update(bit);
            bit
        };
        let digits = 32 - v.leading_zeros();
        let mut k = nonzero as u32;
        while k < 17 && step(k as usize, (digits > k) as u32) != 0 {
            k += 1;
        }
        if k < 2 {
            return k;
        }
        let mut r = 2 | step(15 + k.min(9) as usize, v >> (k - 2) & 1);
        if k == 2 {
            return r;
        }
        r = r << 1 | step(22 + k.min(8) as usize, v >> (k - 3) & 1);
        let rest = k - 3;
        r << rest | c.raw(v & ((1 << rest) - 1), rest)
    }

    #[inline(always)]
    fn last<C: BitCoder>(&mut self, c: &mut C, s: &Site, last: usize) -> usize {
        let around = (s.seen_left.last as usize + s.seen_up.last as usize).div_ceil(2);
        let before = if s.prev.is_some() { s.seen_prev.last as usize } else { around };
        let ctx = ((s.chroma * 16 + around / 4) * 16 + before / 4) * 64;
        self.last.number(c, ctx, 6, last as u32) as usize
    }
}

/// 見込み `r` が、いまの値の大きさ `t` に対してどれくらいか。0〜8で、4は「分からない」。
#[inline(always)]
fn lean(r: i32, t: i32) -> usize {
    let (r4, t) = (r.unsigned_abs() as u64 * 4, t.unsigned_abs() as u64);
    let n = (r4 >= t) as usize + (r4 >= 2 * t) as usize + (r4 >= 4 * t) as usize + (r4 >= 6 * t) as usize;
    if r < 0 { 4 - n } else { 4 + n }
}

impl BlockModel for Fast {
    #[inline(always)]
    fn block<C: BitCoder>(&mut self, c: &mut C, s: &Site, known: &Block) -> (Block, Seen) {
        let mut cur = ZERO_BLOCK;
        let guess = DcGuess::new(s);
        let first = guess.first() as i16 as i32;
        let last = if C::DECODING { 0 } else { last_nonzero(known, s.scan) };
        let last = self.last(c, s, last);

        let mut edges = Edges::new(s);
        edges.settle(s.edges, 0, first);
        // まわりのブロックでの大きさ。64個まとめて先に計算する
        let mut around = [0u32; 64];
        let (l, u) = (s.left, s.up);
        if let Some(p) = s.prev {
            for (k, a) in around.iter_mut().enumerate() {
                *a = (l.block[k].unsigned_abs() as u32 * l.ratio
                    + u.block[k].unsigned_abs() as u32 * u.ratio
                    + p.block[k].unsigned_abs() as u32 * p.ratio * 2)
                    >> 8;
            }
        } else {
            for (k, a) in around.iter_mut().enumerate() {
                *a = (l.block[k].unsigned_abs() as u32 * l.ratio + u.block[k].unsigned_abs() as u32 * u.ratio) >> 7;
            }
        }
        let mut sizes = [0u32; 100]; // 右と下に2つ余白がある、復元済みの大きさ
        for k in (1..=last).rev() {
            let z = (s.scan[k] & 63) as usize;
            let g = (z >> 3) * 10 + (z & 7);
            let inside = (sizes[g + 1] + sizes[g + 10]) * 2 + sizes[g + 11] + sizes[g + 2] + sizes[g + 20];
            let cross = s.cross[z].unsigned_abs() as u32;
            let all = around[z] * 2 + inside + cross * 2 * s.chroma as u32;
            let a = (s.chroma * 64 + z) * 16 + self.level(all / 2);
            let b = (self.level(inside * 2) * 16 + self.level(around[z])) * 4
                + 1024 * s.chroma
                + (k == last) as usize
                + 2 * (cross > 0) as usize;
            let v = known[z] as i32;
            let size = self.magnitude(c, a, b, k == last, v.unsigned_abs());
            if size == 0 {
                continue;
            }
            sizes[g] = size;
            let (ew, now) = (s.edges, size as i32);
            let row = lean(edges.row[z >> 3], ew.row[z].wrapping_mul(now));
            let col = lean(edges.col[z & 7], ew.col[z].wrapping_mul(now));
            let before = s.prev.map_or(0, |p| p.block[z] as i32);
            let negative = (v < 0) as u32;
            let negative = if row == 4 && col == 4 && before == 0 {
                c.raw(negative, 1)
            } else {
                let close = s.prev.is_some() && before.unsigned_abs().abs_diff(size) * 4 <= size;
                let ctx = ((row * 9 + col) * 3 + (before.signum() + 1) as usize) * 2 + close as usize;
                let p = &mut self.sign[ctx * 4 + (z & 7 == 0) as usize + 2 * (z >> 3 == 0) as usize];
                let bit = c.bit(negative, clamp_p(p.sum() >> 1, 64));
                p.update(bit);
                bit
            };
            let v = if negative != 0 { -now } else { now };
            cur[z] = v as i16;
            edges.settle(ew, z, v);
        }

        let by_edge = edges.dc(s, first);
        let best = guess.best(by_edge);
        let by_edge = by_edge.unwrap_or(guess.around);
        let miss = level16(guess.miss.into_iter().min().unwrap_or(0) as u32);
        let split = level16(((by_edge - guess.around).unsigned_abs() + (by_edge - guess.before).unsigned_abs()) * 2);
        let a = AC + 256 * s.chroma + miss * 16 + level16(guess.spread);
        let b = AC + 256 * s.chroma + split * 16 + miss;
        let diff = known[0] as i32 - best;
        let size = self.magnitude(c, a, b, false, diff.unsigned_abs()) as i32;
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
