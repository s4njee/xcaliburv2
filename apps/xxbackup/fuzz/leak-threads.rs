//! Only std. MODE: "scope" leaves the end of the threads to thread::scope, "join" joins each.
use std::cell::RefCell;
use std::hint::black_box;
extern "C" { fn __sanitizer_get_current_allocated_bytes() -> usize; fn __lsan_do_recoverable_leak_check() -> i32; }
thread_local!(static KEPT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) });
fn work() { if std::env::args().nth(1).unwrap() == "leak" { std::mem::forget(black_box(vec![1u8; 77])); } KEPT.with(|kept| *kept.borrow_mut() = black_box(vec![1; 100])); }
fn main() {
    let join = std::env::args().nth(1).unwrap() == "join";
    let rounds: u32 = std::env::args().nth(2).unwrap().parse().unwrap();
    let (mut leaks, mut checks) = (0, 0);
    let start = std::time::Instant::now();
    for round in 0..rounds {
        if start.elapsed().as_secs() > 400 { println!("{round} rounds"); break; }
        let before = unsafe { __sanitizer_get_current_allocated_bytes() };
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..3).map(|_| scope.spawn(work)).collect();
            if join { for thread in threads { thread.join().unwrap(); } }
        });
        // As libFuzzer does: look only if something is still allocated.
        if unsafe { __sanitizer_get_current_allocated_bytes() } <= before { continue; }
        checks += 1;
        if unsafe { __lsan_do_recoverable_leak_check() } != 0 {
            leaks += 1;
            println!("round {round}: a leak");
            if leaks == 3 { break; }
        }
    }
    println!("join={join}: {leaks} leaks in {checks} checks");
}
