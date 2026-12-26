//! 「高速」の予測。4つの文脈の確率を平均する。
//!
//! 1つ符号化するたびに行うのは、回数を数えることだけ。確率は、区切りごとにまとめて作り直す。

use super::*;

/// 2つの確率を足すと65536になるように、1つの表の合計は32768にする。
const WHOLE: u32 = 65536 / 2;
/// 回数の合計がこれを超えたら半分にして、新しいものを重く見る。
const LIMIT: u32 = 4096;

/// 1つの文脈の、番号の出た回数と、そこから作った累積確率。
#[derive(Clone, Copy)]
#[repr(align(64))]
struct Context {
    cdf: Cdf,
    count: [u16; 16],
}

impl Context {
    const NEW: Self = {
        let mut cdf = [0; 16];
        let mut i = 0;
        while i < 16 {
            cdf[i] = (i as u32 * WHOLE / 16) as u16;
            i += 1;
        }
        Context { cdf, count: [0; 16] }
    };

    /// 回数から確率を作り直す。次に作り直すまでの回数を返す。
    #[cold]
    #[inline(never)]
    fn refresh(&mut self) -> u16 {
        let total: u32 = self.count.iter().map(|&n| n as u32).sum();
        // 1度も出ていない番号にも、少しだけ幅を残す
        let scale = ((WHOLE - 32) << 14) / (total * 32 + 16);
        let mut sum = 0;
        for i in 0..16 {
            self.cdf[i] = ((sum * scale) >> 14) as u16 + 2 * i as u16;
            sum += self.count[i] as u32 * 32 + 1;
        }
        if total > LIMIT {
            self.count.iter_mut().for_each(|n| *n -= *n >> 1);
        }
        (total / STEP.0).clamp(1, STEP.1) as u16
    }
}
const STEP: (u32, u32) = (8, 128);

/// 大きさを16択の番号に直したときの、番号ごとの「始まりの値」と「そのまま並べるビット数」。
/// 最後の番号は、それ以上の値すべて。
const BASE: [u16; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 24, 32, 48, 64, 128];
const EXTRA: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 2, 2, 3, 3, 4, 4, 6, 0];

/// 表の使い分け：AC、ブロックの最後のAC、DC。
const AC: usize = 0;
const LAST_AC: usize = 2048;
const DC: usize = 4096;
/// 使うのは DC + 512 まで。2の累乗にしておくと、範囲の確認が速い。
const CONTEXTS: usize = 8192;

pub struct Fast {
    tables: [Box<[Context; CONTEXTS]>; 2],
    /// 確率を作り直すまでの、残りの回数
    left: [Box<[u16; CONTEXTS]>; 2],
    sign: Flags,
    last: Flags,
    dc_sign: Flags,
    escape: Flags,
    /// `level16` を表にしたもの
    level: [u8; 1024],
    /// 64未満の大きさを16択の番号に直す表
    token: [u8; 64],
}

impl Fast {
    pub fn new() -> Self {
        Fast {
            tables: std::array::from_fn(|_| vec![Context::NEW; CONTEXTS].try_into().unwrap_or_else(|_| unreachable!())),
            left: std::array::from_fn(|_| Box::new([1; CONTEXTS])),
            sign: Flags::new(9 * 9 * 3 * 2 * 4),
            last: Flags::new(2 * 256 * 64),
            dc_sign: Flags::new(27),
            escape: Flags::new(16),
            level: std::array::from_fn(|i| level16(i as u32) as u8),
            token: std::array::from_fn(|v| BASE.iter().rposition(|&b| b as usize <= v).unwrap_or(0) as u8),
        }
    }

    #[inline(always)]
    fn level(&self, x: u32) -> usize {
        self.level[x.min(1023) as usize] as usize
    }

    /// 大きさを16択の番号と、そのまま並べる下の桁に分けて符号化する。
    #[inline(always)]
    fn magnitude<C: BitCoder>(&mut self, c: &mut C, at: [usize; 2], v: u32) -> u32 {
        let [i, j] = at.map(|i| i % CONTEXTS);
        let [a, b] = &mut self.tables;
        let (a, b) = (&mut a[i], &mut b[j]);
        let mut cdf = [0; 16];
        for i in 0..16 {
            cdf[i] = a.cdf[i].wrapping_add(b.cdf[i]);
        }
        let token = match v {
            0..64 => self.token[v as usize] as usize,
            64..128 => 14,
            _ => 15,
        };
        let token = c.symbol(token, &cdf) & 15;
        let [left_a, left_b] = &mut self.left;
        for (t, left) in [(a, &mut left_a[i]), (b, &mut left_b[j])] {
            t.count[token] += 1;
            *left -= 1;
            if *left == 0 {
                *left = t.refresh();
            }
        }
        if token < 8 {
            return token as u32;
        }
        if token == 15 {
            // 128以上。けた数を符号化して、残りはそのまま並べる
            let digits = self.escape.number(c, 0, 4, (32 - v.leading_zeros()).wrapping_sub(8) & 15) + 8;
            return 1 << (digits - 1) | c.raw(v & ((1 << (digits - 1)) - 1), digits - 1);
        }
        let n = EXTRA[token] as u32;
        BASE[token] as u32 + c.raw(v.wrapping_sub(BASE[token] as u32) & ((1 << n) - 1), n)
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
    let (a, t) = (r.unsigned_abs(), t.unsigned_abs());
    let n = (a >= t / 4) as usize + (a >= t / 2) as usize + (a >= t) as usize + (a >= t / 2 * 3) as usize;
    if r < 0 { 4 - n } else { 4 + n }
}

/// 3つのブロックの係数の大きさを、位置ごとに重みをつけて足す。
///
/// 16ビットの範囲で計算する（8個ずつまとめて計算できて速い）。大きすぎる値は上限で止める。
#[inline(always)]
fn sum_sizes(near: [(Near, u16); 3]) -> [u16; 64] {
    let mut sum = [0u16; 64];
    for (n, weight) in near {
        let ratio = (n.ratio.min(4095) << 4) as u16;
        for (sum, &v) in sum.iter_mut().zip(n.block) {
            let size = v.unsigned_abs().min(4095) << 4;
            let size = ((size as u32 * ratio as u32) >> 16) as u16;
            *sum = sum.saturating_add(size.saturating_mul(weight));
        }
    }
    sum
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
        // まわりのブロックでの大きさ（4〜6倍）。64個まとめて先に計算する。
        // 前のフレームは、DCの予測が当たっている場所ほど重く見る
        let weight = if guess.miss[1] < guess.miss[0] { 5 } else { 3 };
        let around = match s.prev {
            Some(p) => sum_sizes([(s.left, 1), (s.up, 1), (p, weight)]),
            None => sum_sizes([(s.left, 2), (s.up, 2), (NOWHERE, 0)]),
        };
        let mut sizes = [0u32; 100]; // 右と下に2つ余白がある、復元済みの大きさ
        for k in (1..=last).rev() {
            let z = (s.scan[k] & 63) as usize;
            let g = (z >> 3) * 10 + (z & 7);
            let inside = (sizes[g + 1] + sizes[g + 10]) * 2 + sizes[g + 11] + sizes[g + 2] + sizes[g + 20];
            let cross = s.cross[z].unsigned_abs() as u32;
            let all = self.level((around[z] as u32 + inside * 2 + cross * s.chroma as u32) / 2);
            let end = (k == last) as usize;
            let spot = (s.chroma * 64 + z) * 16;
            let ctx = [
                spot + all,
                (self.level(inside * 2) * 16 + self.level(around[z] as u32)) * 2
                    + (cross > 0) as usize
                    + 512 * s.chroma,
            ];
            let v = known[z] as i32;
            let base = AC + end * LAST_AC;
            // 最後の係数は0ではないので、1を引いて符号化する
            let size = self.magnitude(c, ctx.map(|x| x + base), v.unsigned_abs().wrapping_sub(end as u32)) + end as u32;
            if size == 0 {
                continue;
            }
            sizes[g] = size;
            let (ew, now) = (s.edges, size as i32);
            let row = lean(edges.row[z >> 3], (ew.row[z] as i32).wrapping_mul(now));
            let col = lean(edges.col[z & 7], (ew.col[z] as i32).wrapping_mul(now));
            let before = s.prev.map_or(0, |p| p.block[z] as i32);
            let negative = (v < 0) as u32;
            let negative = if row == 4 && col == 4 && before == 0 {
                c.raw(negative, 1)
            } else {
                let close = s.prev.is_some() && before.unsigned_abs().abs_diff(size) * 4 <= size;
                let ctx = ((row * 9 + col) * 3 + (before.signum() + 1) as usize) * 2 + close as usize;
                let at = ctx * 4 + (z & 7 == 0) as usize + 2 * (z >> 3 == 0) as usize;
                self.sign.bit(c, at, negative)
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
        let a = DC + 256 * s.chroma + miss * 16 + level16(guess.spread);
        let b = DC + 256 * s.chroma + split * 16 + miss;
        let diff = known[0] as i32 - best;
        let size = self.magnitude(c, [a, b], diff.unsigned_abs()) as i32;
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
