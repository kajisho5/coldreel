//! 圧縮したファイル全体の読み書き。形式の仕様は `docs/FORMAT.md` にある。

use crate::chunk::{self, FRAMES, Kind, MAX_LEN};
use crate::hash::{Sha256, crc32c};
use crate::io::{Output, ReadAt};
use crate::job;
use crate::model::Mode;
use crate::mov::{self, Span};
use std::fmt;
use std::fs::File;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"COLDREEL";
const END: &[u8; 8] = b"LEERDLOC";
const VERSION: u16 = 1;
const HEADER: usize = 32;
const CHUNK_HEADER: usize = 40;
/// 末尾の固定部分：SHA-256、チャンク数、CRC、識別子
const TRAILER: usize = 32 + 8 + 4 + 8;
/// 映像以外を区切る長さ
const RAW_LEN: u64 = 4 << 20;
/// ProResのチャンクの、元の長さの目安。これを超えたらフレームを足さない
const SPAN_LEN: u64 = 64 << 20;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// 圧縮ファイルではない、または新しすぎる
    Format(&'static str),
    /// 壊れている。元のファイルでの範囲
    Damaged(Vec<Range<u64>>),
    /// 解凍はできたが、記録したSHA-256と違う
    Hash,
    /// 処理中に元のファイルが変わった
    Changed,
    /// 書いた内容を読み直したら違っていた
    WriteBack,
    /// ProResの映像がない
    NoVideo,
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => match e.kind() {
                io::ErrorKind::NotFound => write!(f, "ファイルが見つかりません"),
                io::ErrorKind::AlreadyExists => write!(f, "同じ名前のファイルがすでにあります"),
                io::ErrorKind::PermissionDenied => write!(f, "読み書きする権限がありません"),
                io::ErrorKind::StorageFull => write!(f, "ディスクの空きが足りません"),
                _ => write!(f, "読み書きに失敗しました（{e}）"),
            },
            Error::Format(s) => write!(f, "{s}"),
            Error::Damaged(ranges) => {
                write!(f, "ファイルが壊れています。戻せない範囲（元のファイルでの位置）：")?;
                ranges.iter().try_for_each(|r| write!(f, "\n  {}〜{} バイト", r.start, r.end))
            }
            Error::Hash => write!(f, "元のファイルと一致しません（SHA-256が違います）"),
            Error::Changed => write!(f, "処理中に元のファイルが変わりました"),
            Error::WriteBack => write!(f, "書き込んだ内容を読み直すと違っていました。ディスクを確認してください"),
            Error::NoVideo => write!(f, "ProResの映像が見つからないため、圧縮しませんでした"),
        }
    }
}

impl std::error::Error for Error {}

type Result<T> = std::result::Result<T, Error>;

/// 進み具合。元のファイルでの処理済みバイト数と、圧縮後のバイト数。
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64);

/// 解凍したものの受け取り先。元のファイルでの範囲と、その中身。
type Sink<'a> = &'a mut dyn FnMut(Range<u64>, Option<&[u8]>) -> io::Result<()>;

/// 圧縮した結果のまとめ。
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub original: u64,
    pub packed: u64,
    pub frames: u64,
    pub skipped: u64,
}

/// チャンク1つ分の計画。
struct Plan {
    range: Range<u64>,
    frames: Vec<Span>,
}

/// ファイル全体を、映像のチャンクとそれ以外に区切る。
fn plan(len: u64, frames: &[Span]) -> Vec<Plan> {
    let mut out = Vec::new();
    let raw = |from: u64, to: u64, out: &mut Vec<Plan>| {
        let mut at = from;
        while at < to {
            let end = to.min(at + RAW_LEN);
            out.push(Plan { range: at..end, frames: Vec::new() });
            at = end;
        }
    };
    let (mut at, mut i) = (0, 0);
    while i < frames.len() {
        let start = frames[i].0;
        let mut n = 1;
        while n < FRAMES && frames.get(i + n).is_some_and(|f| f.0 + f.1 - start <= SPAN_LEN) {
            n += 1;
        }
        let group = &frames[i..i + n];
        let end = group[n - 1].0 + group[n - 1].1;
        i += n;
        if end - start > MAX_LEN as u64 {
            continue; // 大きすぎるフレーム。そのまま入れる
        }
        raw(at, start, &mut out);
        out.push(Plan { range: start..end, frames: group.iter().map(|f| (f.0 - start, f.1)).collect() });
        at = end;
    }
    raw(at, len, &mut out);
    out
}

fn read_range(file: &impl ReadAt, r: &Range<u64>) -> io::Result<Vec<u8>> {
    let mut b = vec![0; (r.end - r.start) as usize];
    file.read_at(&mut b, r.start)?;
    Ok(b)
}

/// 圧縮する。`output` があれば上書きせずに失敗する。
///
/// チャンクごとに解凍して元と比べ、書き終えた後にはディスクから読み直して確かめる。
pub fn pack(input: &Path, output: &Path, mode: Mode, threads: usize, progress: Progress) -> Result<Summary> {
    refuse_existing(output)?;
    let file = File::open(input)?;
    let len = file.metadata()?.len();
    let frames = mov::find_frames(&file, len)?;
    if frames.is_empty() {
        return Err(Error::NoVideo);
    }
    let plans = plan(len, &frames);

    let mut out = Output::create(output)?;
    out.write(&file_header(mode, len))?;
    let mut summary = Summary { original: len, packed: HEADER as u64, ..Summary::default() };
    let mut sha = Sha256::new();
    let mut index = Vec::with_capacity(plans.len());
    let work = |i: usize| -> io::Result<_> {
        let data = read_range(&file, &plans[i].range)?;
        let spans: Vec<_> = plans[i].frames.iter().map(|f| (f.0 as usize, f.1 as usize)).collect();
        let packed = chunk::pack(&data, &spans, mode);
        Ok((data, packed))
    };
    job::ordered(plans.len(), threads, work, |i, result| {
        let (data, packed) = match result {
            Some(r) => r?,
            // 圧縮処理の不具合。元のデータは無事なので、縮めずに入れる
            None => {
                let data = read_range(&file, &plans[i].range)?;
                let skipped = plans[i].frames.len();
                (data, chunk::Packed { kind: Kind::Raw, payload: Vec::new(), frames: 0, skipped })
            }
        };
        sha.update(&data);
        let body = if packed.kind == Kind::Raw { &data } else { &packed.payload };
        index.push(summary.packed);
        out.write(&chunk_header(packed.kind, &plans[i].range, &data, body))?;
        out.write(body)?;
        summary.packed += (CHUNK_HEADER + body.len()) as u64;
        summary.frames += packed.frames as u64;
        summary.skipped += packed.skipped as u64;
        progress(plans[i].range.end, summary.packed);
        Ok::<_, Error>(())
    })?;
    if file.metadata()?.len() != len {
        return Err(Error::Changed);
    }
    let trailer = trailer(&index, &sha.finish());
    out.write(&trailer)?;
    summary.packed += trailer.len() as u64;

    out.file().sync_all()?;
    read_back(out.file(), summary.packed, len)?;
    out.finish(output)?;
    Ok(summary)
}

fn refuse_existing(p: &Path) -> io::Result<()> {
    if p.try_exists()? { Err(io::ErrorKind::AlreadyExists.into()) } else { Ok(()) }
}

/// 書いた内容が、チャンクごとのCRCと合うか。
fn read_back(file: &File, size: u64, len: u64) -> Result<()> {
    let a = Archive::read(file, size)?;
    if a.len != len || !a.holes().is_empty() || a.sha.is_none() {
        return Err(Error::WriteBack);
    }
    for c in &a.chunks {
        if crc32c(&read_range(file, &c.body)?) != c.body_crc {
            return Err(Error::WriteBack);
        }
    }
    Ok(())
}

fn file_header(mode: Mode, len: u64) -> [u8; HEADER] {
    let mut h = [0; HEADER];
    h[..8].copy_from_slice(MAGIC);
    h[8..10].copy_from_slice(&VERSION.to_le_bytes());
    h[10] = Kind::from(mode) as u8;
    h[16..24].copy_from_slice(&len.to_le_bytes());
    let crc = crc32c(&h[..28]);
    h[28..].copy_from_slice(&crc.to_le_bytes());
    h
}

fn chunk_header(kind: Kind, range: &Range<u64>, data: &[u8], body: &[u8]) -> [u8; CHUNK_HEADER] {
    let mut h = [0; CHUNK_HEADER];
    h[0] = kind as u8;
    h[4..8].copy_from_slice(&crc32c(data).to_le_bytes());
    h[8..16].copy_from_slice(&range.start.to_le_bytes());
    h[16..24].copy_from_slice(&(data.len() as u64).to_le_bytes());
    h[24..32].copy_from_slice(&(body.len() as u64).to_le_bytes());
    h[32..36].copy_from_slice(&crc32c(body).to_le_bytes());
    let crc = crc32c(&h[..36]);
    h[36..].copy_from_slice(&crc.to_le_bytes());
    h
}

fn trailer(index: &[u64], sha: &[u8; 32]) -> Vec<u8> {
    let mut t: Vec<u8> = index.iter().flat_map(|p| p.to_le_bytes()).collect();
    t.extend(sha);
    t.extend((index.len() as u64).to_le_bytes());
    let crc = crc32c(&t);
    t.extend(crc.to_le_bytes());
    t.extend(END);
    t
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// 圧縮ファイルの中のチャンク。
#[derive(Debug, Clone)]
struct Chunk {
    kind: Kind,
    /// 元のファイルでの範囲
    range: Range<u64>,
    /// 圧縮ファイルでの、データ本体の範囲
    body: Range<u64>,
    data_crc: u32,
    body_crc: u32,
}

/// 開いた圧縮ファイル。
pub struct Archive {
    /// 元のファイルの長さ
    pub len: u64,
    pub mode: Mode,
    chunks: Vec<Chunk>,
    /// 末尾の目次が壊れているとNone
    sha: Option<[u8; 32]>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<(File, Archive)> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let a = Archive::read(&file, size)?;
        Ok((file, a))
    }

    fn read(file: &impl ReadAt, size: u64) -> Result<Archive> {
        const NOT_OURS: Error = Error::Format("coldreelで圧縮したファイルではありません");
        if size < HEADER as u64 {
            return Err(NOT_OURS);
        }
        let mut h = [0; HEADER];
        file.read_at(&mut h, 0)?;
        if &h[..8] != MAGIC {
            return Err(NOT_OURS);
        }
        if u16::from_le_bytes([h[8], h[9]]) != VERSION {
            return Err(Error::Format("新しい形式のファイルです。coldreelを新しいバージョンにしてください"));
        }
        let mode = match Kind::from_byte(h[10]) {
            Some(Kind::ProResSmall) => Mode::Small,
            _ => Mode::Fast,
        };
        if crc32c(&h[..28]) != u32_at(&h, 28) {
            return Err(Error::Format("ファイルの先頭が壊れていて、読めません"));
        }
        let len = u64_at(&h, 16);
        let (chunks, sha) = match read_trailer(file, size)? {
            Some((index, sha)) => {
                let read = index.iter().map(|&at| read_chunk(file, at, size));
                (read.filter_map(|c| c.transpose()).collect::<io::Result<Vec<_>>>()?, Some(sha))
            }
            None => (walk_chunks(file, size)?, None),
        };
        // 元の位置の順に、重ならないものだけを使う
        let mut end = 0;
        let chunks = chunks
            .into_iter()
            .filter(|c| {
                let ok = c.range.start >= end && c.range.end <= len;
                if ok {
                    end = c.range.end;
                }
                ok
            })
            .collect();
        Ok(Archive { len, mode, chunks, sha })
    }

    /// どのチャンクにも入っていない範囲。
    fn holes(&self) -> Vec<Range<u64>> {
        let mut at = 0;
        let ends = self.chunks.iter().map(|c| c.range.clone()).chain(std::iter::once(self.len..self.len));
        let mut out = Vec::new();
        for r in ends {
            if r.start > at {
                out.push(at..r.start);
            }
            at = r.end;
        }
        out
    }

    /// 縮めた映像が、元のファイルのうち何バイト分か。
    pub fn video_bytes(&self) -> u64 {
        self.chunks.iter().filter(|c| c.kind != Kind::Raw).map(|c| c.range.end - c.range.start).sum()
    }

    pub fn sha256(&self) -> Option<&[u8; 32]> {
        self.sha.as_ref()
    }

    /// 全体を解凍し、順に `sink` へ渡す。壊れた範囲は `None` を渡し、最後にまとめてエラーで返す。
    fn decode(&self, file: &File, threads: usize, sink: Sink) -> Result<()> {
        let mut damaged = Vec::new();
        let mut sha = Sha256::new();
        let mut at = 0;
        let work = |i: usize| -> io::Result<Option<Vec<u8>>> {
            let c = &self.chunks[i];
            let body = read_range(file, &c.body)?;
            if crc32c(&body) != c.body_crc {
                return Ok(None);
            }
            let data = chunk::unpack(c.kind, &body, (c.range.end - c.range.start) as usize);
            Ok(data.filter(|d| crc32c(d) == c.data_crc))
        };
        job::ordered(self.chunks.len(), threads, work, |i, result| {
            let r = self.chunks[i].range.clone();
            if r.start > at {
                damaged.push(at..r.start);
                sink(at..r.start, None)?;
            }
            at = r.end;
            match result.transpose()?.flatten() {
                Some(data) => {
                    sha.update(&data);
                    sink(r, Some(&data))
                }
                None => {
                    damaged.push(r.clone());
                    sink(r, None)
                }
            }
        })?;
        if at < self.len {
            damaged.push(at..self.len);
            sink(at..self.len, None)?;
        }
        if !damaged.is_empty() {
            return Err(Error::Damaged(join(damaged)));
        }
        match self.sha {
            Some(s) if s == sha.finish() => Ok(()),
            Some(_) => Err(Error::Hash),
            None => Err(Error::Format("中身はすべて読めましたが、末尾の目次が壊れています")),
        }
    }
}

/// 隣り合う範囲をつなげる。
fn join(ranges: Vec<Range<u64>>) -> Vec<Range<u64>> {
    let mut out: Vec<Range<u64>> = Vec::new();
    for r in ranges {
        match out.last_mut() {
            Some(l) if l.end == r.start => l.end = r.end,
            _ => out.push(r),
        }
    }
    out
}

/// 末尾の目次。壊れているとNone。
fn read_trailer(file: &impl ReadAt, size: u64) -> io::Result<Option<(Vec<u64>, [u8; 32])>> {
    let room = size - HEADER as u64;
    if room < TRAILER as u64 {
        return Ok(None);
    }
    let mut t = [0; TRAILER];
    file.read_at(&mut t, size - TRAILER as u64)?;
    let count = u64_at(&t, 32);
    if &t[44..] != END || count > (room - TRAILER as u64) / (CHUNK_HEADER as u64 + 8) {
        return Ok(None);
    }
    let start = size - TRAILER as u64 - count * 8;
    let b = read_range(file, &(start..size - 12))?;
    if crc32c(&b) != u32_at(&t, 40) {
        return Ok(None);
    }
    let index = b.as_chunks::<8>().0[..count as usize].iter().map(|&p| u64::from_le_bytes(p)).collect();
    Ok(Some((index, t[..32].try_into().unwrap())))
}

/// 位置 `at` のチャンクの見出し。壊れているとNone。
fn read_chunk(file: &impl ReadAt, at: u64, size: u64) -> io::Result<Option<Chunk>> {
    let body = match at.checked_add(CHUNK_HEADER as u64) {
        Some(b) if b <= size => b,
        _ => return Ok(None),
    };
    let mut h = [0; CHUNK_HEADER];
    file.read_at(&mut h, at)?;
    let (start, len, packed) = (u64_at(&h, 8), u64_at(&h, 16), u64_at(&h, 24));
    let valid = crc32c(&h[..36]) == u32_at(&h, 36)
        && len > 0
        && len <= MAX_LEN as u64
        && packed <= size - body
        && packed <= MAX_LEN as u64
        && start.checked_add(len).is_some();
    let Some(kind) = Kind::from_byte(h[0]).filter(|_| valid) else { return Ok(None) };
    Ok(Some(Chunk {
        kind,
        range: start..start + len,
        body: body..body + packed,
        data_crc: u32_at(&h, 4),
        body_crc: u32_at(&h, 32),
    }))
}

/// 目次が壊れているときに、先頭から順にたどる。見出しが壊れたところで止まる。
fn walk_chunks(file: &impl ReadAt, size: u64) -> io::Result<Vec<Chunk>> {
    let mut out = Vec::new();
    let mut at = HEADER as u64;
    while let Some(c) = read_chunk(file, at, size)? {
        at = c.body.end;
        out.push(c);
    }
    Ok(out)
}

/// 解凍に失敗したとき、戻せた部分だけを残すファイルの名前。
pub fn partial_name(output: &Path) -> PathBuf {
    let mut p = output.as_os_str().to_os_string();
    p.push(".partial");
    p.into()
}

/// 解凍する。`output` があれば上書きせずに失敗する。
///
/// 壊れていたときは、戻せない範囲を0で埋めたものを [`partial_name`] に残し、エラーを返す。
pub fn unpack(input: &Path, output: &Path, threads: usize, progress: Progress) -> Result<u64> {
    refuse_existing(output)?;
    let (file, archive) = Archive::open(input)?;
    let mut out = Output::create(output)?;
    let result = archive.decode(&file, threads, &mut |range, data| {
        match data {
            Some(d) => out.write(d)?,
            None => out.skip(range.end - range.start)?,
        }
        progress(range.end, 0);
        Ok(())
    });
    match result {
        Ok(()) => {
            out.finish(output)?;
            Ok(archive.len)
        }
        Err(e @ (Error::Damaged(_) | Error::Hash | Error::Format(_))) => {
            out.file().set_len(archive.len)?;
            out.finish(&partial_name(output))?;
            Err(e)
        }
        Err(e) => Err(e),
    }
}

/// ファイルを書かずに、全体を解凍して確かめる。
pub fn verify(input: &Path, threads: usize, progress: Progress) -> Result<u64> {
    let (file, archive) = Archive::open(input)?;
    archive.decode(&file, threads, &mut |range, _| {
        progress(range.end, 0);
        Ok(())
    })?;
    Ok(archive.len)
}
