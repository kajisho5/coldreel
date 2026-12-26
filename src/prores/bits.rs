//! ビット単位の読み書きと、ProResの可変長符号。

use super::tables::Codebook;

pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        BitReader { data, pos: 0 }
    }

    /// 次の57ビット以上を、上の桁に詰めて返す。終わりより先は0。
    #[inline(always)]
    pub fn window(&self) -> u64 {
        let i = self.pos >> 3;
        let word = match self.data.get(i..i + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().unwrap()),
            None => (0..8).fold(0, |a, k| a << 8 | self.data.get(i + k).copied().unwrap_or(0) as u64),
        };
        word << (self.pos & 7)
    }

    #[inline(always)]
    pub fn skip(&mut self, bits: u32) {
        self.pos += bits as usize;
    }

    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8
    }

    /// 残りがすべて0のビットか。
    pub fn rest_is_zero(&self) -> bool {
        self.window() == 0 && self.data.iter().skip((self.pos >> 3) + 1).all(|&b| b == 0)
    }

    /// 読み終えた位置をバイト境界へ切り上げたときに、残っているバイト数。
    pub fn bytes_left(&self) -> usize {
        self.data.len().saturating_sub(self.pos.div_ceil(8))
    }
}

/// `window` の先頭にある符号を読む。値とビット数を返す。長すぎる符号はNone。
#[inline(always)]
pub fn read_code(window: u64, cb: Codebook) -> Option<(u32, u32)> {
    let zeros = window.leading_zeros();
    if zeros > cb.switch {
        if zeros > 20 {
            return None;
        }
        let n = cb.exp + 2 * zeros - cb.switch;
        let v = (window >> (64 - n)) as u32;
        Some((v - (1 << cb.exp) + ((cb.switch + 1) << cb.rice), n))
    } else {
        let n = zeros + 1 + cb.rice;
        let v = (window >> (64 - n)) as u32;
        Some(((zeros << cb.rice) + (v & ((1 << cb.rice) - 1)), n))
    }
}

/// 出力先の末尾へビットを書き足す。
pub struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    acc: u64,
    len: u32,
}

impl<'a> BitWriter<'a> {
    pub fn new(out: &'a mut Vec<u8>) -> Self {
        BitWriter { out, acc: 0, len: 0 }
    }

    /// `n` は32以下。
    #[inline(always)]
    pub fn put(&mut self, v: u32, n: u32) {
        self.acc = self.acc << n | v as u64;
        self.len += n;
        if self.len >= 32 {
            self.len -= 32;
            self.out.extend_from_slice(&((self.acc >> self.len) as u32).to_be_bytes());
        }
    }

    #[inline(always)]
    pub fn code(&mut self, v: u32, cb: Codebook) {
        let limit = (cb.switch + 1) << cb.rice;
        if v < limit {
            let zeros = v >> cb.rice;
            self.put(1 << cb.rice | (v & ((1 << cb.rice) - 1)), zeros + 1 + cb.rice);
        } else {
            let v = v - limit + (1 << cb.exp);
            let n = 32 - v.leading_zeros();
            let zeros = n + cb.switch - cb.exp;
            if zeros + n <= 32 {
                self.put(v, zeros + n);
            } else {
                self.put(0, zeros);
                self.put(v, n);
            }
        }
    }

    /// 0を足してバイト境界にそろえる。
    pub fn finish(mut self) {
        while self.len > 0 {
            let n = self.len.min(8);
            self.len -= n;
            self.out.push(((self.acc >> self.len) << (8 - n)) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tables::*;
    use super::*;

    #[test]
    fn every_codebook_round_trips() {
        let books = DC.iter().chain(&RUN).chain(&LEVEL).chain(std::iter::once(&FIRST_DC));
        for &cb in books {
            let values: Vec<u32> = (0..600).chain([1023, 1024, 4095, 32_767, 65_535, 131_070]).collect();
            let mut out = Vec::new();
            let mut w = BitWriter::new(&mut out);
            values.iter().for_each(|&v| w.code(v, cb));
            w.finish();
            let mut r = BitReader::new(&out);
            for &v in &values {
                let (got, n) = read_code(r.window(), cb).unwrap();
                assert_eq!(got, v);
                r.skip(n);
            }
            assert!(!r.overrun() && r.rest_is_zero() && r.bytes_left() == 0);
        }
    }
}
