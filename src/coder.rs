//! 二値の算術符号と、出現回数つきの確率。
//!
//! 計算はすべて整数で行う。圧縮と解凍でCPUが違っても、同じ確率にならないと解凍できないため。

/// 圧縮と解凍の両方で同じ予測処理を使うための窓口。
/// 圧縮側は渡されたビットを書いてそのまま返し、解凍側は引数を無視して読んだビットを返す。
pub trait BitCoder {
    const DECODING: bool;
    /// `p1` は「1が出る確率」（65536倍、1〜65535）。
    fn bit(&mut self, bit: u32, p1: u32) -> u32;
    /// 予測できないビットを、確率を使わずにそのまま並べる。`n` は32以下。
    fn raw(&mut self, value: u32, n: u32) -> u32;
}

#[inline(always)]
fn split(lo: u32, hi: u32, p1: u32) -> u32 {
    lo + (((hi - lo) as u64 * p1 as u64) >> 16) as u32
}

pub struct Encoder {
    coded: Vec<u8>,
    raw: Vec<u8>,
    lo: u32,
    hi: u32,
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
        Encoder { coded: Vec::new(), raw: Vec::new(), lo: 0, hi: !0, acc: 0, acc_len: 0 }
    }

    /// 出力は「算術符号の長さ（4バイト）・算術符号・そのまま並べたビット」。
    pub fn finish(mut self) -> Vec<u8> {
        self.coded.extend(self.lo.to_be_bytes());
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
        let mid = split(self.lo, self.hi, p1);
        if bit != 0 {
            self.hi = mid;
        } else {
            self.lo = mid + 1;
        }
        while (self.lo ^ self.hi) >> 24 == 0 {
            self.coded.push((self.hi >> 24) as u8);
            self.lo <<= 8;
            self.hi = self.hi << 8 | 255;
        }
        bit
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
}

/// 足りない分は0として読む。壊れた入力でも止まらず、違いは呼び出し側のCRCで見つける。
pub struct Decoder<'a> {
    coded: &'a [u8],
    pos: usize,
    lo: u32,
    hi: u32,
    code: u32,
    raw: &'a [u8],
    raw_pos: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(data: &'a [u8]) -> Option<Self> {
        let n = u32::from_le_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let body = &data[4..];
        let mut d = Decoder {
            coded: body.get(..n)?,
            pos: 0,
            lo: 0,
            hi: !0,
            code: 0,
            raw: &body[n..],
            raw_pos: 0,
        };
        for _ in 0..4 {
            d.code = d.code << 8 | d.next_byte();
        }
        Some(d)
    }

    #[inline(always)]
    fn next_byte(&mut self) -> u32 {
        let b = self.coded.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b as u32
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
        let mid = split(self.lo, self.hi, p1);
        let bit = (self.code <= mid) as u32;
        if bit != 0 {
            self.hi = mid;
        } else {
            self.lo = mid + 1;
        }
        while (self.lo ^ self.hi) >> 24 == 0 {
            self.lo <<= 8;
            self.hi = self.hi << 8 | 255;
            self.code = self.code << 8 | self.next_byte();
        }
        bit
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
                0 => (0, next() & 1, [1, 24, 30_000, 65_511, 65_535][next() as usize % 5]),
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
            if n == 0 { e.bit(v, p) } else { e.raw(v, n) };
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
