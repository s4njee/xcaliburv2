//! Only std. MODE: "scope" leaves the end of the threads to thread::scope, "join" joins each.
use std::cell::RefCell;
use std::hint::black_box;
extern "C" { fn __lsan_do_recoverable_leak_check() -> i32; }
thread_local!(static KEPT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) });
fn work() { KEPT.with(|kept| *kept.borrow_mut() = black_box(vec![1; 100])); }
fn main() {
    let join = std::env::args().nth(1).unwrap() == "join";
    let rounds: u32 = std::env::args().nth(2).unwrap().parse().unwrap();
    let mut leaks = 0;
    for round in 0..rounds {
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..3).map(|_| scope.spawn(work)).collect();
            if join { for thread in threads { thread.join().unwrap(); } }
        });
        if unsafe { __lsan_do_recoverable_leak_check() } != 0 {
            leaks += 1;
            println!("round {round}: a leak");
            if leaks == 3 { break; }
        }
    }
    println!("join={join}: {leaks} leaks");
}
