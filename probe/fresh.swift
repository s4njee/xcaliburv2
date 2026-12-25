import Foundation
// A new exFAT volume, a few files written at once, watched for 3.5 s, then moved to its Trash.
func st(_ p: String) -> [Int] {
    var s = stat(); guard lstat(p, &s) == 0 else { return [] }
    return [s.st_mtimespec.tv_sec * 1000 + s.st_mtimespec.tv_nsec / 1_000_000, s.st_ctimespec.tv_sec * 1000 + s.st_ctimespec.tv_nsec / 1_000_000, Int(truncatingIfNeeded: s.st_ino), Int(s.st_size)]
}
func now() -> Int { Int(Date().timeIntervalSince1970 * 1000) }
let d = CommandLine.arguments[1]
let ps = (0..<4).map { d + "/f\($0)" }
var a = [[Int]](), w = [Int]()
for p in ps {
    let fd = open(p, O_CREAT | O_WRONLY | O_TRUNC, 0o666); _ = "other".withCString { write(fd, $0, 5) }; close(fd)
    a.append(st(p)); w.append(now())
}
let start = Date(); var told = Set<Int>(); var last = a
while Date().timeIntervalSince(start) < 3.5 {
    for k in ps.indices { let b = st(ps[k]); if b != last[k] { print("CHANGED f\(k) after \(now()-w[k]) ms: \(a[k]) -> \(b), wrote at \(w[k])"); last[k] = b } }
    usleep(3000)
}
for k in ps.indices {
    var out: NSURL?
    do { try FileManager.default.trashItem(at: URL(fileURLWithPath: ps[k]), resultingItemURL: &out) } catch { print("trash:", error); continue }
    let b = st(out!.path!); if b.isEmpty || b[0] != last[k][0] { print("ACROSS f\(k): \(last[k]) -> \(b)") }
}
print("done")
