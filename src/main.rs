mod args;

use args::Command;
use coldreel::Mode;
use coldreel::archive::{self, Archive, Error};
use coldreel::hash::hex;
use std::io::{IsTerminal, Write};
use std::process::ExitCode;
use std::time::{Duration, Instant};

fn main() -> ExitCode {
    let command = match args::parse(std::env::args_os().skip(1)) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}\n使い方は coldreel --help で表示します");
            return ExitCode::from(2);
        }
    };
    match run(command) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(if matches!(e, Error::NoVideo) { 2 } else { 1 })
        }
    }
}

fn run(command: Command) -> Result<(), Error> {
    match command {
        Command::Help => println!("{}", args::HELP),
        Command::Version => println!("coldreel {}", env!("CARGO_PKG_VERSION")),
        Command::Pack { input, output, mode, threads } => {
            let total = std::fs::metadata(&input)?.len();
            let mut meter = Meter::new(total);
            let s = archive::pack(&input, &output, mode, threads, &mut |done, packed| meter.show(done, Some(packed)))?;
            meter.clear();
            println!("{} → {}（{}）", size(s.original), size(s.packed), saved(s.original, s.packed));
            println!("解凍して、元のファイルと一致することを確かめました");
            if s.skipped > 0 {
                println!(
                    "{}フレームのうち{}フレームは、読み解けないため縮めていません",
                    s.frames + s.skipped,
                    s.skipped
                );
            }
            println!("{}", output.display());
        }
        Command::Unpack { input, output, threads } => {
            let mut meter = Meter::new(Archive::open(&input)?.1.len);
            let result = archive::unpack(&input, &output, threads, &mut |done, _| meter.show(done, None));
            meter.clear();
            if let Err(Error::Damaged(_) | Error::Hash | Error::Format(_)) = &result {
                let partial = archive::partial_name(&output);
                if partial.exists() {
                    eprintln!("戻せた部分だけを残しました（戻せない範囲は0）：{}", partial.display());
                }
            }
            println!("{} を元に戻しました。圧縮前と完全に一致しています", size(result?));
            println!("{}", output.display());
        }
        Command::Verify { input, threads } => {
            let mut meter = Meter::new(Archive::open(&input)?.1.len);
            let result = archive::verify(&input, threads, &mut |done, _| meter.show(done, None));
            meter.clear();
            println!("壊れていません。{} の元のファイルに戻せます", size(result?));
        }
        Command::Info { input } => {
            let (file, a) = Archive::open(&input)?;
            let packed = file.metadata()?.len();
            println!("元の大きさ    {}", size(a.len));
            println!("圧縮後        {}（{}）", size(packed), saved(a.len, packed));
            println!("方式          {}", if a.mode == Mode::Small { "高圧縮" } else { "高速" });
            println!("縮めた映像    {}（それ以外はそのまま）", size(a.video_bytes()));
            println!("元のSHA-256   {}", a.sha256().map_or("末尾の目次が壊れていて読めません".into(), |s| hex(s)));
        }
    }
    Ok(())
}

fn size(n: u64) -> String {
    match n {
        0..1_000_000 => format!("{:.1}KB", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}MB", n as f64 / 1e6),
        _ => format!("{:.2}GB", n as f64 / 1e9),
    }
}

fn saved(from: u64, to: u64) -> String {
    let p = 100.0 * (1.0 - to as f64 / from.max(1) as f64);
    if p >= 0.0 { format!("{p:.1}%減") } else { format!("{:.1}%増", -p) }
}

/// 進み具合の表示。画面につながっているときだけ出す。
struct Meter {
    total: u64,
    start: Instant,
    last: Option<Instant>,
    on: bool,
}

impl Meter {
    fn new(total: u64) -> Self {
        Meter { total, start: Instant::now(), last: None, on: std::io::stderr().is_terminal() }
    }

    fn show(&mut self, done: u64, packed: Option<u64>) {
        if !self.on || self.last.is_some_and(|t| t.elapsed() < Duration::from_millis(200)) {
            return;
        }
        self.last = Some(Instant::now());
        let speed = done as f64 / self.start.elapsed().as_secs_f64().max(1e-3) / 1e6;
        let percent = 100.0 * done as f64 / self.total.max(1) as f64;
        let ratio = packed.map_or(String::new(), |p| format!("  {}", saved(done, p)));
        eprint!("\r\x1b[K{percent:5.1}%  毎秒{speed:.0}MB{ratio}");
        let _ = std::io::stderr().flush();
    }

    fn clear(&self) {
        if self.on && self.last.is_some() {
            eprint!("\r\x1b[K");
        }
    }
}
