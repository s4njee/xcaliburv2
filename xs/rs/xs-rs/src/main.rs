/// The Linux releases are musl builds, whose `malloc` is slow: it took most of a no-op
/// run's own CPU time (XS-N5 in `xs/backlog.md`, and `xs/ARCHITECTURE.md`).
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    xs_engine::main();
}
