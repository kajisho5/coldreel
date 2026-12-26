//! 仕事を複数のスレッドで進め、結果を番号順に受け取る。

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Condvar, Mutex};
use std::thread;

struct State<T> {
    next: usize,
    taken: usize,
    ready: BTreeMap<usize, Option<T>>,
    stop: bool,
}

/// `work(0..count)` を並列に行い、`sink` へ番号順に渡す。`sink` は呼び出し元のスレッドで動く。
///
/// 先に進みすぎてメモリを使わないように、受け取り待ちは `threads + 2` 個までにする。
/// `work` が異常終了した番号は、Noneとして渡す。`sink` がエラーを返したら、残りを始めずに終える。
pub fn ordered<T: Send, E>(
    count: usize,
    threads: usize,
    work: impl Fn(usize) -> T + Sync,
    mut sink: impl FnMut(usize, Option<T>) -> Result<(), E>,
) -> Result<(), E> {
    let threads = threads.clamp(1, count.max(1));
    let window = threads + 2;
    let state = Mutex::new(State { next: 0, taken: 0, ready: BTreeMap::new(), stop: false });
    let (room, arrived) = (Condvar::new(), Condvar::new());
    thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let mut s = state.lock().unwrap();
                    while !s.stop && s.next < count && s.next >= s.taken + window {
                        s = room.wait(s).unwrap();
                    }
                    if s.stop || s.next >= count {
                        return;
                    }
                    let i = s.next;
                    s.next += 1;
                    drop(s);
                    let result = catch_unwind(AssertUnwindSafe(|| work(i))).ok();
                    state.lock().unwrap().ready.insert(i, result);
                    arrived.notify_one();
                }
            });
        }
        for i in 0..count {
            let mut s = state.lock().unwrap();
            let result = loop {
                match s.ready.remove(&i) {
                    Some(r) => break r,
                    None => s = arrived.wait(s).unwrap(),
                }
            };
            s.taken = i + 1;
            drop(s);
            room.notify_all();
            if let Err(e) = sink(i, result) {
                state.lock().unwrap().stop = true;
                room.notify_all();
                return Err(e);
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_order_for_any_number_of_threads() {
        for threads in [1, 2, 3, 7, 16] {
            let mut got = Vec::new();
            let r: Result<(), ()> = ordered(
                100,
                threads,
                |i| i * i,
                |i, v| {
                    assert_eq!(v, Some(i * i));
                    got.push(i);
                    Ok(())
                },
            );
            assert!(r.is_ok() && got.iter().copied().eq(0..100));
        }
    }

    #[test]
    fn stops_on_error_and_survives_a_crash() {
        let r = ordered(50, 4, |i| assert_ne!(i, 3), |i, v| if v.is_none() { Err(i) } else { Ok(()) });
        assert_eq!(r, Err(3));
        assert_eq!(ordered(0, 4, |_| (), |_, _| Err(())), Ok(()));
    }
}
