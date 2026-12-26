//! エントロピー符号（rANS）と、出現回数つきの確率。
//!
//! 計算はすべて整数で行う。圧縮と解凍でCPUが違っても、同じ確率にならないと解凍できないため。

/// 圧縮と解凍の両方で同じ予測処理を使うための窓口。
/// 圧縮側は渡された値を書いてそのまま返し、解凍側は引数を無視して読んだ値を返す。
pub trait BitCoder {
    const DECODING: bool;
    /// `p1` は「1が出る確率」（65536倍、4〜65532）。
    fn bit(&mut self, bit: u32, p1: u32) -> u32;
    /// 16択。`cdf[i]` は「iより小さい値が出る確率」（65536倍）で、必ず4以上ずつ増える。`cdf[0]` は0。
    fn symbol(&mut self, symbol: usize, cdf: &Cdf) -> usize;
    /// 予測できないビットを、確率を使わずにそのまま並べる。`n` は32以下。
    fn raw(&mut self, value: u32, n: u32) -> u32;
    /// 区切り。圧縮側は、ここまでをまとめて符号にする。解凍側も同じ場所で呼ぶこと。
    fn sync(&mut self);
}

/// 16択の累積確率。
pub type Cdf = [u16; 16];

/// rANSの状態の下限。状態は常に `LOW` 以上 `LOW << 32` 未満。
const LOW: u64 = 1 << 31;

/// 2の64乗より、倍精度の誤差の分だけ小さい値。
const INVERSE: f64 = (1u128 << 64) as f64 * (1.0 - 1.0 / (1u64 << 50) as f64);

/// rANSは後ろから順に符号化するので、区切りまで「始まりと幅」をためておく。
pub struct Encoder {
    /// 上位16ビットが始まり、下位16ビットが幅−1
    steps: Vec<u32>,
    words: Vec<u32>,
    coded: Vec<u8>,
    raw: Vec<u8>,
    acc: u64,
    acc_len: u32,
}

impl Default for Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Encoder {
    pub fn new() -> Self {
        Encoder { steps: Vec::new(), words: Vec::new(), coded: Vec::new(), raw: Vec::new(), acc: 0, acc_len: 0 }
    }

    /// 出力は「符号の長さ（4バイト）・符号・そのまま並べたビット」。
    pub fn finish(mut self) -> Vec<u8> {
        if !self.steps.is_empty() {
            self.sync();
        }
        while self.acc_len > 0 {
            let n = self.acc_len.min(8);
            self.acc_len -= n;
            self.raw.push((((self.acc >> self.acc_len) << (8 - n)) & 255) as u8);
        }
        let mut out = Vec::with_capacity(4 + self.coded.len() + self.raw.len());
        out.extend((self.coded.len() as u32).to_le_bytes());
        out.extend(self.coded);
        out.extend(self.raw);
        out
    }
}

impl BitCoder for Encoder {
    const DECODING: bool = false;

    #[inline(always)]
    fn bit(&mut self, bit: u32, p1: u32) -> u32 {
        self.steps.push(if bit != 0 { p1 - 1 } else { p1 << 16 | (65535 - p1) });
        bit
    }

    #[inline(always)]
    fn symbol(&mut self, symbol: usize, cdf: &Cdf) -> usize {
        let start = cdf[symbol & 15];
        let end = if symbol < 15 { cdf[(symbol + 1) & 15] } else { 0 };
        self.steps.push((start as u32) << 16 | end.wrapping_sub(start).wrapping_sub(1) as u32);
        symbol
    }

    #[inline(always)]
    fn raw(&mut self, value: u32, n: u32) -> u32 {
        self.acc = self.acc << n | value as u64;
        self.acc_len += n;
        if self.acc_len >= 32 {
            self.acc_len -= 32;
            self.raw.extend_from_slice(&((self.acc >> self.acc_len) as u32).to_be_bytes());
        }
        value
    }

    fn sync(&mut self) {
        let mut x = LOW;
        for &s in self.steps.iter().rev() {
            let (start, width) = ((s >> 16) as u64, (s & 65535) as u64 + 1);
            // 割り算は遅いので、逆数を掛けて商を出し、足りなければ1を足す。
            // 逆数は必ず小さめに作り、xは幅の2の47乗倍より小さいので、ずれは1までに収まる
            debug_assert!(width >= 4);
            let inverse = (INVERSE / width as i64 as f64) as i64 as u64;
            if x >= width << 47 {
                self.words.push(x as u32);
                x >>= 32;
            }
            let quotient = ((x as u128 * inverse as u128) >> 64) as u64;
            let rest = x - quotient * width;
            let short = (rest >= width) as u64;
            x += ((quotient + short) << 16) - (quotient + short) * width + start;
        }
        self.words.extend([x as u32, (x >> 32) as u32]);
        self.coded.extend(self.words.iter().rev().flat_map(|w| w.to_le_bytes()));
        self.steps.clear();
        self.words.clear();
    }
}

/// 足りない分は0として読む。壊れた入力でも止まらず、違いは呼び出し側のCRCで見つける。
pub struct Decoder<'a> {
    x: u64,
    coded: &'a [u8],
    pos: usize,
    raw: &'a [u8],
    raw_pos: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(data: &'a [u8]) -> Option<Self> {
        let n = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let body = &data[4..];
        let mut d = Decoder { x: 0, coded: body.get(..n)?, pos: 0, raw: &body[n..], raw_pos: 0 };
        d.sync();
        Some(d)
    }

    #[inline(always)]
    fn word(&mut self) -> u64 {
        let w = self.coded.get(self.pos..self.pos + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
        self.pos += 4;
        w as u64
    }

    #[inline(always)]
    fn advance(&mut self, start: u32, width: u32) {
        self.x = (self.x >> 16) * width as u64 + (self.x as u32 & 65535).wrapping_sub(start) as u64;
        if self.x < LOW {
            self.x = self.x << 32 | self.word();
        }
    }

    /// 書かれた量を大きく超えて読んだか。でたらめな入力を早めに打ち切るために使う。
    pub fn overrun(&self) -> bool {
        self.pos > self.coded.len() + 8 || self.raw_pos > self.raw.len() * 8 + 64
    }
}

impl BitCoder for Decoder<'_> {
    const DECODING: bool = true;

    #[inline(always)]
    fn bit(&mut self, _: u32, p1: u32) -> u32 {
        let bit = (self.x as u32 & 65535) < p1;
        let (start, width) = if bit { (0, p1) } else { (p1, 65536 - p1) };
        self.advance(start, width);
        bit as u32
    }

    #[inline(always)]
    fn symbol(&mut self, _: usize, cdf: &Cdf) -> usize {
        let at = self.x as u16;
        // 昇順なので、`at` 以下の印は下の桁に隙間なく並ぶ
        let below = (0..16).fold(0u16, |m, i| m | ((cdf[i] <= at) as u16) << i);
        let s = below.trailing_ones() as usize - 1;
        let start = cdf[s & 15];
        let end = if s < 15 { cdf[(s + 1) & 15] } else { 0 };
        self.advance(start as u32, end.wrapping_sub(start).wrapping_sub(1) as u32 + 1);
        s
    }

    #[inline(always)]
    fn raw(&mut self, _: u32, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let i = self.raw_pos >> 3;
        let word = match self.raw.get(i..i + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().unwrap()),
            None => (0..8).fold(0, |a, k| a << 8 | self.raw.get(i + k).copied().unwrap_or(0) as u64),
        };
        let v = (word << (self.raw_pos & 7)) >> (64 - n);
        self.raw_pos += n as usize;
        v as u32
    }

    fn sync(&mut self) {
        self.x = self.word() << 32;
        self.x |= self.word();
    }
}

const fn reciprocals() -> [u32; 1024] {
    let mut t = [0; 1024];
    let mut i = 0;
    while i < 1024 {
        t[i] = 655_360 / (10 * i as u32 + 16);
        i += 1;
    }
    t
}
static RECIP: [u32; 1024] = reciprocals();

/// 出現回数を数え、はじめは速く、慣れてきたらゆっくり動く確率。
/// 上位22ビットが確率、下位10ビットが回数。
#[derive(Clone, Copy)]
pub struct Counter(u32);

impl Counter {
    pub const HALF: Counter = Counter(1 << 31);

    /// 1が出る確率（65536倍）。
    #[inline(always)]
    pub fn p(self) -> u32 {
        self.0 >> 16
    }

    #[inline(always)]
    pub fn update(&mut self, bit: u32, limit: u32) {
        let n = self.0 & 1023;
        let p = (self.0 >> 10) as i32;
        let target = if bit != 0 { (1 << 22) - 1 } else { 0 };
        let p = p + (((target - p) as i64 * RECIP[n as usize] as i64) >> 16) as i32;
        self.0 = (p as u32) << 10 | if n < limit { n + 1 } else { n };
    }
}

/// 確率を0と1の端から離す。端に届くと、外れたときに符号化できなくなる。
#[inline(always)]
pub fn clamp_p(p: u32, margin: u32) -> u32 {
    p.clamp(margin, 65535 - margin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_mixed_bits() {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed >> 8
        };
        let plan: Vec<(u32, u32, u32)> = (0..50_000)
            .map(|i| match i % 5 {
                0 => (0, next() & 1, [4, 24, 30_000, 65_511, 65_532][next() as usize % 5]),
                1 => (1, 0, 0),
                2 => (32, next() << 8 ^ next(), 0),
                _ => {
                    let n = next() % 20 + 1;
                    (n, next() & ((1 << n) - 1), 0)
                }
            })
            .map(|(n, v, p)| if n == 1 { (1, v & 1, 0) } else { (n, v, p) })
            .collect();
        let mut e = Encoder::new();
        for &(n, v, p) in &plan {
            if n == 0 {
                e.bit(v, p)
            } else {
                e.raw(v, n)
            };
        }
        let out = e.finish();
        let mut d = Decoder::new(&out).unwrap();
        for &(n, v, p) in &plan {
            assert_eq!(v, if n == 0 { d.bit(0, p) } else { d.raw(0, n) });
        }
        assert!(!d.overrun());
    }

    #[test]
    fn broken_length_is_refused() {
        assert!(Decoder::new(&[]).is_none());
        assert!(Decoder::new(&[9, 0, 0, 0, 1]).is_none());
    }
}
