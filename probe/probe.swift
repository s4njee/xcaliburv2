import Foundation
// Dates of just-written exFAT files: while waiting, and across a move to the volume's own Trash.
struct S: Equatable { var m: Int; var c: Int; var i: UInt64 }
func st(_ p: String) -> S {
    var s = stat(); guard lstat(p, &s) == 0 else { return S(m: 0, c: 0, i: 0) }
    return S(m: s.st_mtimespec.tv_sec * 1_000_000_000 + s.st_mtimespec.tv_nsec,
             c: s.st_ctimespec.tv_sec * 1_000_000_000 + s.st_ctimespec.tv_nsec, i: s.st_ino)
}
func write(_ p: String) {
    let fd = open(p, O_CREAT | O_WRONLY | O_TRUNC, 0o644); _ = "other".withCString { Foundation.write(fd, $0, 5) }; close(fd)
}
let d = CommandLine.arguments[1]
func ms(_ a: Int, _ b: Int) -> Double { Double(b - a) / 1e6 }
func show(_ label: String, _ n: Int, _ r: [String]) { print("\(label): \(r.count) of \(n) changed", r.prefix(6)) }
print("mount:", { var f = statfs(); statfs(d, &f); return withUnsafePointer(to: &f.f_fstypename) { $0.withMemoryRebound(to: CChar.self, capacity: 16) { String(cString: $0) } } }(), "flags", { var f = statfs(); statfs(d, &f); return String(f.f_flags, radix: 16) }())
let one = d + "/one"; write(one); print("sample mtime ns", st(one).m % 1_000_000_000)
func waiting(_ label: String, _ act: () -> Void, _ seconds: Double) {
    let ps = (0..<40).map { d + "/\(label)\($0)" }
    var a = [S](); for p in ps { write(p); a.append(st(p)) }
    act(); let t = Date(); var r = [String]()
    var left = Set(ps.indices)
    repeat {
        for k in left { let b = st(ps[k]); if b != a[k] { r.append("after \(Int(Date().timeIntervalSince(t)*1000)) ms: m \(ms(a[k].m,b.m)) c \(ms(a[k].c,b.c)) ino \(a[k].i==b.i)"); left.remove(k) } }
        usleep(20_000)
    } while Date().timeIntervalSince(t) < seconds
    show(label, ps.count, r)
}
waiting("idle", {}, 12)
waiting("sync", { sync() }, 1)
waiting("fsync", { for k in 0..<40 { let fd = open(d + "/fsync\(k)", O_RDONLY); fsync(fd); close(fd) } }, 0.5)
waiting("newfolder", { mkdir(d + "/dir", 0o755) }, 1)
for wait in [0.0, 0.3] {
    var r = [String](); let n = wait == 0 ? 150 : 30
    for k in 0..<n {
        let p = d + "/t\(k)-\(wait).txt"; write(p); let a = st(p)
        if wait > 0 { usleep(UInt32(wait * 1e6)) }
        let before = st(p); var out: NSURL?
        do { try FileManager.default.trashItem(at: URL(fileURLWithPath: p), resultingItemURL: &out) } catch { print("trash:", error); break }
        let b = st(out!.path!)
        if before != a { r.append("BEFORE m \(ms(a.m,before.m))") }
        else if b.m != a.m { r.append("ACROSS m \(ms(a.m,b.m)) c \(ms(a.c,b.c)) ino \(a.i==b.i)") }
    }
    show("trash wait \(wait)", n, r)
}
