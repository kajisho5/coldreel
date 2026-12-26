//! 位置を指定した読み出しと、書きかけを残さないファイル出力。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// 読む位置を引数で渡す。複数のスレッドから同じファイルを読んでも混ざらない。
pub trait ReadAt {
    /// `buf` をちょうど埋める。足りなければエラー。
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<()>;
}

impl ReadAt for File {
    #[cfg(unix)]
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(self, buf, at)
    }

    #[cfg(windows)]
    fn read_at(&self, mut buf: &mut [u8], mut at: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match std::os::windows::fs::FileExt::seek_read(self, buf, at) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    buf = &mut buf[n..];
                    at += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl ReadAt for &[u8] {
    fn read_at(&self, buf: &mut [u8], at: u64) -> io::Result<()> {
        let from = usize::try_from(at).ok().and_then(|a| self.get(a..)?.get(..buf.len()));
        buf.copy_from_slice(from.ok_or(io::ErrorKind::UnexpectedEof)?);
        Ok(())
    }
}

/// 仮の名前で書き、終わったら正式な名前に変える。途中でやめると仮のファイルを消す。
pub struct Output {
    file: Option<File>,
    temp: PathBuf,
}

impl Output {
    pub fn create(target: &Path) -> io::Result<Output> {
        let mut name = target.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let temp = target.with_file_name(name);
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(&temp)?;
        Ok(Output { file: Some(file), temp })
    }

    pub fn file(&mut self) -> &mut File {
        self.file.as_mut().expect("書き終える前にだけ呼ぶ")
    }

    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.file().write_all(data)
    }

    /// 書かずに飛ばす。飛ばした範囲は0になる。
    pub fn skip(&mut self, n: u64) -> io::Result<()> {
        let n = i64::try_from(n).map_err(|_| io::ErrorKind::InvalidInput)?;
        self.file().seek(SeekFrom::Current(n)).map(|_| ())
    }

    /// ディスクまで書き終えてから、`target` に名前を変える。すでにあれば上書きせずに失敗する。
    pub fn finish(mut self, target: &Path) -> io::Result<()> {
        self.file().sync_all()?;
        self.file = None; // Windowsでは、開いたままだと名前を変えられない
        // ハードリンクは、同じ名前のファイルがあると必ず失敗する
        match fs::hard_link(&self.temp, target) {
            Ok(()) => Ok(()), // 仮の名前はDropで消える
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Err(e),
            // exFATなど、ハードリンクを使えないディスク
            Err(_) if target.try_exists()? => Err(io::ErrorKind::AlreadyExists.into()),
            Err(_) => fs::rename(&self.temp, target),
        }
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.file = None;
        let _ = fs::remove_file(&self.temp);
    }
}
