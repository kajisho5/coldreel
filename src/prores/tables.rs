//! SMPTE RDD 36 に載っている走査順と、符号の種類を選ぶ表。

/// 係数の走査順（プログレッシブ）。値は8×8ブロック内の位置（行×8＋列）。
pub const SCAN_PROGRESSIVE: [u8; 64] = [
    0, 1, 8, 9, 2, 3, 10, 11, 16, 17, 24, 25, 18, 19, 26, 27, 4, 5, 12, 20, 13, 6, 7, 14, 21, 28,
    29, 22, 15, 23, 30, 31, 32, 33, 40, 48, 41, 34, 35, 42, 49, 56, 57, 50, 43, 36, 37, 44, 51, 58,
    59, 52, 45, 38, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// 係数の走査順（インターレース）。
pub const SCAN_INTERLACED: [u8; 64] = [
    0, 8, 1, 9, 16, 24, 17, 25, 2, 10, 3, 11, 18, 26, 19, 27, 32, 40, 33, 34, 41, 48, 56, 49, 42,
    35, 43, 50, 57, 58, 51, 59, 4, 12, 5, 6, 13, 20, 28, 21, 14, 7, 15, 22, 29, 36, 44, 37, 30, 23,
    31, 38, 45, 52, 60, 53, 46, 39, 47, 54, 61, 62, 55, 63,
];

/// 符号の種類。ライス符号と指数ゴロム符号をつなげたもの。
#[derive(Clone, Copy)]
pub struct Codebook {
    /// 先頭の0の数がこれを超えたら指数ゴロム符号に切り替わる。
    pub switch: u32,
    pub rice: u32,
    pub exp: u32,
}

const fn cb(switch: u32, rice: u32, exp: u32) -> Codebook {
    Codebook { switch, rice, exp }
}

pub const FIRST_DC: Codebook = cb(0, 5, 6);
/// 直前のDC差分の符号語で選ぶ（6以上は最後）。
pub const DC: [Codebook; 7] =
    [cb(0, 0, 1), cb(0, 1, 2), cb(0, 1, 2), cb(1, 2, 3), cb(1, 2, 3), cb(0, 3, 4), cb(0, 3, 4)];
/// 直前のゼロの連続数で選ぶ（15以上は最後）。
pub const RUN: [Codebook; 16] = [
    cb(2, 0, 1),
    cb(2, 0, 1),
    cb(1, 0, 1),
    cb(1, 0, 1),
    cb(0, 0, 1),
    cb(1, 1, 2),
    cb(1, 1, 2),
    cb(1, 1, 2),
    cb(1, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 2, 3),
];
/// 直前の値の大きさで選ぶ（9以上は最後）。
pub const LEVEL: [Codebook; 10] = [
    cb(0, 0, 1),
    cb(2, 0, 2),
    cb(1, 0, 1),
    cb(2, 0, 1),
    cb(0, 0, 1),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 1, 2),
    cb(0, 2, 3),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_visit_every_position_once() {
        for scan in [SCAN_PROGRESSIVE, SCAN_INTERLACED] {
            let mut seen = [false; 64];
            scan.iter().for_each(|&i| seen[i as usize] = true);
            assert!(seen.iter().all(|&s| s));
        }
    }
}
