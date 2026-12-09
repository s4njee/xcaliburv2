#include "dd.h"
#include "transport.h"

#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>
#include <fcntl.h>
#include <zstd.h>

#ifdef __linux__
#include <linux/fs.h>
#include <sys/sysmacros.h>
#include <fstream>
#else
#include <sys/disk.h>
#include <sys/mount.h>
#endif

#include <algorithm>
#include <array>
#include <charconv>
#include <cerrno>
#include <chrono>
#include <cmath>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <limits>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace {
using u64 = uint64_t;
constexpr size_t MAX_BLOCK = 64 * 1024 * 1024;
volatile sig_atomic_t interrupted = 0;
void stop(int signal) { interrupted = signal; }

int fail(const std::string& message) {
  fprintf(stderr, "xs dd: %s\n", message.c_str());
  return 1;
}
std::string error(const char* action, const std::string& path) {
  return std::string(action) + " " + path + ": " + strerror(errno);
}
bool mul(u64 a, u64 b, u64& out) {
  if (b && a > (u64)std::numeric_limits<off_t>::max() / b) return false;
  out = a * b;
  return true;
}
bool parse_number(std::string_view text, u64& value) {
  if (text.empty() || text.front() == '-' || text.front() == '+') return false;
  size_t pos = 0;
  u64 n = 0;
  for (; pos < text.size() && text[pos] >= '0' && text[pos] <= '9'; ++pos) {
    unsigned digit = (unsigned)(text[pos] - '0');
    if (n > (std::numeric_limits<u64>::max() - digit) / 10) return false;
    n = n * 10 + digit;
  }
  if (!pos) return false;
  std::string_view suffix = text.substr(pos);
  u64 scale = 1;
  if (suffix == "b") scale = 512;
  else if (suffix == "k" || suffix == "K" || suffix == "KiB") scale = 1024;
  else if (suffix == "M" || suffix == "MiB") scale = 1024 * 1024;
  else if (suffix == "G" || suffix == "GiB") scale = 1024ull * 1024 * 1024;
  else if (suffix == "T" || suffix == "TiB") scale = 1024ull * 1024 * 1024 * 1024;
  else if (suffix == "kB") scale = 1000;
  else if (suffix == "MB") scale = 1000 * 1000;
  else if (suffix == "GB") scale = 1000ull * 1000 * 1000;
  else if (suffix == "TB") scale = 1000ull * 1000 * 1000 * 1000;
  else if (!suffix.empty()) return false;
  if (n > std::numeric_limits<u64>::max() / scale) return false;
  value = n * scale;
  return true;
}
void help() {
  fputs(R"(Usage: xs dd if=IMAGE of=OUTPUT [bs=SIZE] [count=BLOCKS] [skip=BLOCKS] [seek=BLOCKS] [--yes]

Write a raw image to a local file or unmounted disk. The default block size is 512 bytes.
Use bs=4M for images. With a device at either end, xs INPUT OUTPUT is shorthand
for a 4 MiB copy and automatically unpacks archives when writing a disk.
For .xz or .zst backups, -N selects the codec level. One endpoint may be on an
SSH host with a matching xs. Sizes accept K/M/G/T (powers of 1024) or kB/MB/GB/TB.

  if=PATH          input file; '-' reads standard input
  of=PATH          output file or device; '-' writes standard output
  bs=SIZE          input/output block size
  count=N          copy at most N input blocks
  skip=N           skip N input blocks
  seek=N           skip N output blocks
  conv=notrunc     preserve the existing tail of a regular output file
  conv=fsync       accepted; xs dd always syncs output before success
  status=progress  show progress even when stderr is redirected
  status=none      suppress progress and the final summary
  --progress[=json]  show progress, or newline-delimited JSON on stderr
  --no-progress    suppress live progress, retain the final summary
  --unpack         unpack a recognized compressed image or archive with xc
  --xz=N           create an XZ backup file at level 0 through 9
  --zstd=N         create a Zstandard backup file at level 1 through 22
  --yes            confirm writing to a disk without an interactive prompt

Disk targets are never written while mounted. Check the output path carefully:
writing a disk replaces its partition table and data. Progress measures bytes
successfully written; completion is reported only after output sync succeeds.
)", stdout);
}

struct Fd {
  int value = -1;
  bool owned = false;
  void reset() {
    if (owned && value >= 0) close(value);
    value = -1;
    owned = false;
  }
  ~Fd() { reset(); }
};

bool disk_device(const struct stat& st, const std::string& path) {
#ifdef __linux__
  (void)path;
  return S_ISBLK(st.st_mode);
#else
  std::string name = path.substr(path.find_last_of('/') == std::string::npos ? 0 : path.find_last_of('/') + 1);
  return S_ISCHR(st.st_mode) && (name.rfind("disk", 0) == 0 || name.rfind("rdisk", 0) == 0);
#endif
}

#ifdef __linux__
std::string sys_device(unsigned maj, unsigned min) {
  std::string path = "/sys/dev/block/" + std::to_string(maj) + ":" + std::to_string(min);
  char* resolved = realpath(path.c_str(), nullptr);
  if (!resolved) return {};
  std::string result(resolved);
  free(resolved);
  return result;
}
bool mounted_disk(const struct stat& st, const std::string&) {
  std::string target = sys_device(major(st.st_rdev), minor(st.st_rdev));
  std::ifstream mounts("/proc/self/mountinfo");
  if (target.empty() || !mounts) return true;  // Cannot prove the device is unmounted.
  std::string line;
  while (std::getline(mounts, line)) {
    size_t first = line.find(' '), second = first == std::string::npos ? first : line.find(' ', first + 1);
    size_t third = second == std::string::npos ? second : line.find(' ', second + 1);
    if (second == std::string::npos || third == std::string::npos) continue;
    std::string id = line.substr(second + 1, third - second - 1);
    unsigned maj = 0, min = 0;
    if (sscanf(id.c_str(), "%u:%u", &maj, &min) != 2) continue;
    if (maj == major(st.st_rdev) && min == minor(st.st_rdev)) return true;
    std::string mounted = sys_device(maj, min);
    if (!target.empty() && !mounted.empty() &&
        ((mounted.size() > target.size() && mounted.compare(0, target.size(), target) == 0 && mounted[target.size()] == '/') ||
         (target.size() > mounted.size() && target.compare(0, mounted.size(), mounted) == 0 && target[mounted.size()] == '/'))) return true;
  }
  return false;
}
bool same_disk(const struct stat& source, const struct stat& target, const std::string&, const std::string&) {
  std::string a = sys_device(major(source.st_rdev), minor(source.st_rdev));
  std::string b = sys_device(major(target.st_rdev), minor(target.st_rdev));
  return source.st_rdev == target.st_rdev || (!a.empty() && !b.empty() &&
      (a == b || (a.size() > b.size() && a.compare(0, b.size(), b) == 0 && a[b.size()] == '/') ||
       (b.size() > a.size() && b.compare(0, a.size(), a) == 0 && b[a.size()] == '/')));
}
#else
std::string disk_name(std::string path) {
  size_t slash = path.find_last_of('/');
  if (slash != std::string::npos) path.erase(0, slash + 1);
  if (path.rfind("rdisk", 0) == 0) path.erase(0, 1);
  if (path.rfind("disk", 0) != 0) return {};
  size_t i = 4;
  while (i < path.size() && path[i] >= '0' && path[i] <= '9') ++i;
  return i == 4 ? std::string{} : path.substr(0, i);
}
bool mounted_disk(const struct stat&, const std::string& path) {
  std::string target = disk_name(path);
  if (target.empty()) return true;
  struct statfs* mounts = nullptr;
  int count = getmntinfo(&mounts, MNT_NOWAIT);
  if (count <= 0) return true;
  for (int i = 0; i < count; ++i)
    if (disk_name(mounts[i].f_mntfromname) == target) return true;
  return false;
}
bool same_disk(const struct stat& source, const struct stat& target, const std::string& input, const std::string& output) {
  return source.st_rdev == target.st_rdev ||
      (!disk_name(input).empty() && disk_name(input) == disk_name(output));
}
bool unmount_disk(const std::string& path) {
  std::string disk = disk_name(path);
  if (disk.empty()) return false;
  pid_t child = fork();
  if (child < 0) return false;
  if (child == 0) {
    int null = open("/dev/null", O_WRONLY);
    if (null >= 0) { dup2(null, STDOUT_FILENO); close(null); }
    execl("/usr/sbin/diskutil", "diskutil", "unmountDisk", disk.c_str(), (char*)nullptr);
    _exit(127);
  }
  int status = 0;
  while (waitpid(child, &status, 0) < 0) {
    if (errno != EINTR) return false;
  }
  return WIFEXITED(status) && WEXITSTATUS(status) == 0;
}
#endif

u64 device_capacity(int fd) {
#ifdef __linux__
  u64 bytes = 0;
  return ioctl(fd, BLKGETSIZE64, &bytes) == 0 ? bytes : 0;
#else
  uint64_t blocks = 0;
  uint32_t block_size = 0;
  if (ioctl(fd, DKIOCGETBLOCKCOUNT, &blocks) || ioctl(fd, DKIOCGETBLOCKSIZE, &block_size) || !block_size ||
      blocks > std::numeric_limits<u64>::max() / block_size) return 0;
  return blocks * block_size;
#endif
}

bool confirm_disk(const std::string& path) {
  FILE* tty = fopen("/dev/tty", "r+");
  if (!tty) return false;
  fprintf(tty, "xs dd: writing %s will overwrite its partition table and data.\nType the device path to continue: ", path.c_str());
  fflush(tty);
  char answer[1024]{};
  bool confirmed = fgets(answer, sizeof answer, tty) && std::string(answer) == path + "\n";
  fclose(tty);
  return confirmed;
}

std::string size_text(double bytes) {
  static const char* units[] = {"B", "K", "M", "G", "T"};
  int unit = 0;
  while (bytes >= 1000 && unit < 4) { bytes /= 1000; ++unit; }
  char text[40];
  if (unit) snprintf(text, sizeof text, "%.2f%s", bytes, units[unit]);
  else snprintf(text, sizeof text, "%.0f%s", bytes, units[unit]);
  return text;
}
std::string eta_text(double seconds) {
  u64 n = (u64)std::max(0.0, seconds + .5);
  char text[40];
  if (n >= 3600) snprintf(text, sizeof text, "%llu:%02llu:%02llu", (unsigned long long)(n / 3600), (unsigned long long)(n / 60 % 60), (unsigned long long)(n % 60));
  else snprintf(text, sizeof text, "%llu:%02llu", (unsigned long long)(n / 60), (unsigned long long)(n % 60));
  return text;
}

struct Display {
  enum Mode { Auto, Off, On, Json } mode = Auto;
  bool tty = false, silent = false, syncing = false, unpacking = false, receiving = false, verifying = false;
  u64 done = 0, total = 0, last_done = 0;
  bool known = false;
  std::chrono::steady_clock::time_point start = std::chrono::steady_clock::now(), last = start, printed = start;
  double rate = 0;

  void update(bool final = false, bool success = true, bool force = false) {
    if (silent) return;
    auto now = std::chrono::steady_clock::now();
    double elapsed = std::chrono::duration<double>(now - start).count();
    double interval = std::chrono::duration<double>(now - last).count();
    if (interval >= .1) {
      double instant = (double)(done - last_done) / interval;
      rate += (instant - rate) * std::min(1.0, interval);
      last_done = done;
      last = now;
    }
    bool show = mode == Json || mode == On || (mode == Auto && tty);
    if (!show && !final) return;
    if (!final && !force && std::chrono::duration<double>(now - printed).count() < (tty ? .1 : 1.0)) return;
    printed = now;
    if (mode == Json) {
      fprintf(stderr, "{\"type\":\"%s\",\"bytes\":%llu,\"bytes_total\":", final ? "complete" : "progress", (unsigned long long)done);
      if (known) fprintf(stderr, "%llu", (unsigned long long)total);
      else fputs("null", stderr);
      fprintf(stderr, ",\"elapsed_ms\":%llu,\"phase\":\"%s\"", (unsigned long long)(elapsed * 1000), final ? (success ? "complete" : "failed") : unpacking ? "unpacking" : syncing ? "syncing" : receiving ? "receiving" : verifying ? "verifying" : "writing");
      if (final) fprintf(stderr, ",\"success\":%s", success ? "true" : "false");
      fputs("}\n", stderr);
      return;
    }
    if (!show && final) {
      fprintf(stderr, "xs dd: %s written in %.1fs (%s/s)%s\n", size_text(done).c_str(), elapsed,
              size_text(elapsed > 0 ? done / elapsed : 0).c_str(), success ? "" : " [incomplete]");
      return;
    }
    double display_rate = final ? (elapsed > 0 ? done / elapsed : 0) : rate;
    std::string tail = size_text(done);
    if (known) tail += "/" + size_text(total);
    tail += "  " + size_text(display_rate) + "/s";
    if (!final && known && done < total && display_rate > 1) tail += "  ETA " + eta_text((total - done) / display_rate);
    if (final) tail += success ? "  complete" : "  incomplete";
    else if (syncing) tail += "  syncing";
    else if (receiving) tail += "  receiving";
    else if (verifying) tail += "  verifying";
    if (tty) {
      winsize ws{};
      int columns = ioctl(STDERR_FILENO, TIOCGWINSZ, &ws) == 0 && ws.ws_col ? ws.ws_col : 80;
      int width = std::clamp(columns - (int)tail.size() - 12, 0, 30);
      int unicode_cells = 0;
      std::string bar;
      if (known && width >= 6) {
        unicode_cells = width;
        double frac = total ? std::clamp((double)done / total, 0.0, 1.0) : 1.0;
        int filled = (int)(frac * width);
        for (int i = 0; i < filled; ++i) bar += "━";
        for (int i = filled; i < width; ++i) bar += "─";
        bar = " " + bar + " " + std::to_string((int)(frac * 100)) + "%  ";
      } else if (!known) bar = " writing  ";
      std::string line = bar + tail;
      if ((int)line.size() - 2 * unicode_cells > columns - 1) { line = tail; unicode_cells = 0; }
      if (!unicode_cells && (int)line.size() >= columns) line.resize((size_t)std::max(0, columns - 1));
      fprintf(stderr, "\r\x1b[2K%s", line.c_str());
      if (final) fputc('\n', stderr);
    } else {
      fprintf(stderr, "xs dd: %s%s\n", known ? std::to_string(total ? std::min(100, (int)((double)done / total * 100)) : 100).append("%  ").c_str() : "", tail.c_str());
    }
    fflush(stderr);
  }
};

namespace fs = std::filesystem;

std::string lower_ascii(std::string name) {
  for (char& c : name) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
  return name;
}

// A conventional filename for xc's suffix hints and raw output name. Container
// contents are still identified and validated by xc, not extracted here.
std::string archive_alias(const std::string& path, std::string_view header) {
  std::string name = lower_ascii(path);
  for (auto suffix : {".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".tar.lz4", ".tar",
                      ".tgz", ".txz", ".tbz", ".tbz2", ".tzst", ".tlz4", ".zip", ".7z", ".rar"})
    if (name.ends_with(suffix)) return std::string("archive") + suffix;
  for (auto suffix : {".gz", ".xz", ".bz2", ".zst", ".lz4"})
    if (name.ends_with(suffix)) return std::string("image.img") + suffix;
  if (header.starts_with("\x1f\x8b")) return "image.img.gz";
  if (header.starts_with(std::string_view("\xfd" "7zXZ\0", 6))) return "image.img.xz";
  if (header.starts_with("BZh")) return "image.img.bz2";
  if (header.starts_with("\x28\xb5\x2f\xfd") ||
      (header.size() >= 4 && (static_cast<unsigned char>(header[0]) & 0xf0) == 0x50 &&
       header.substr(1, 3) == "\x2a\x4d\x18")) return "image.img.zst";
  if (header.starts_with("\x04\x22\x4d\x18")) return "image.img.lz4";
  if (header.starts_with("PK\x03\x04") || header.starts_with("PK\x05\x06") ||
      header.starts_with("PK\x07\x08")) return "archive.zip";
  if (header.starts_with("7z\xbc\xaf\x27\x1c")) return "archive.7z";
  if (header.starts_with("Rar!\x1a\x07")) return "archive.rar";
  if (header.size() >= 262 && header.substr(257, 5) == "ustar") return "archive.tar";
  return {};
}

struct Staging {
  fs::path root;
  ~Staging() {
    if (!root.empty()) {
      std::error_code ec;
      fs::remove_all(root, ec);
    }
  }
};

std::string unpack_image(Staging& stage, int input_fd, const std::string& alias, bool progress, Fd& decoded) {
  const auto executable = executable_path();
  auto xc = fs::path(executable).parent_path() / "xc";
  if (executable.empty() || access(xc.c_str(), X_OK))
    return "archive extraction requires xc next to xs (build with the xc submodule initialized)";

  const char* temp = getenv("TMPDIR");
  std::error_code ec;
  auto parent = fs::absolute(temp && *temp ? temp : "/tmp", ec);
  if (ec) return "cannot resolve temporary directory: " + ec.message();
  std::string pattern = (parent / "xs-image.XXXXXX").string();
  if (!mkdtemp(pattern.data())) return error("cannot create temporary directory", pattern);
  stage.root = pattern;

  auto archive = stage.root / alias;
  auto tree = stage.root / "contents";
  if (!fs::create_directory(tree, ec)) return "cannot create extraction directory: " + ec.message();
  // Keep using the already-open input even if the source path is replaced.
#ifdef __linux__
  auto inherited = "/proc/self/fd/" + std::to_string(input_fd);
#else
  auto inherited = "/dev/fd/" + std::to_string(input_fd);
#endif
  fs::create_symlink(inherited, archive, ec);
  if (ec) return "cannot prepare archive input: " + ec.message();

  pid_t child = fork();
  if (child < 0) return error("cannot start", xc.string());
  if (!child) {
    if (fcntl(input_fd, F_SETFD, 0) == 0) {
      if (progress) execl(xc.c_str(), "xc", "--extract", "--", archive.c_str(), tree.c_str(), (char*)nullptr);
      else execl(xc.c_str(), "xc", "--extract", "--quiet", "--", archive.c_str(), tree.c_str(), (char*)nullptr);
    }
    _exit(127);
  }
  int status = 0;
  for (;;) {
    if (interrupted) kill(child, SIGTERM);
    if (waitpid(child, &status, 0) >= 0) break;
    if (errno != EINTR) return error("cannot wait for", xc.string());
  }
  if (!WIFEXITED(status) || WEXITSTATUS(status) != 0)
    return "xc could not extract the image";

  fs::path image;
  for (fs::recursive_directory_iterator it(tree, ec), end; !ec && it != end; it.increment(ec)) {
    bool regular = fs::is_regular_file(it->symlink_status(ec));
    if (ec) break;
    if (!regular) continue;
    auto extension = lower_ascii(it->path().extension().string());
    if (extension != ".img" && extension != ".iso" && extension != ".raw") continue;
    if (!image.empty()) return "archive contains more than one .img, .iso, or .raw image";
    image = it->path();
  }
  if (ec) return "cannot inspect extracted image: " + ec.message();
  if (image.empty()) return "archive does not contain a regular .img, .iso, or .raw image";
  decoded.value = open(image.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW);
  if (decoded.value < 0) return error("cannot open extracted image", image.string());
  decoded.owned = true;
  return {};
}

constexpr size_t IMAGE_BLOCK = 4 * 1024 * 1024;
enum class BackupCodec { Zstd, Xz };
constexpr std::string_view BACKUP_ZSTD = "XSIMGZ01", BACKUP_XZ = "XSIMGX01";
constexpr std::string_view BACKUP_OK = "XSIMGOK1";

bool compression_level(std::string_view value, int& level, BackupCodec codec = BackupCodec::Zstd) {
  auto [end, ec] = std::from_chars(value.data(), value.data() + value.size(), level);
  return ec == std::errc{} && end == value.data() + value.size() &&
         (codec == BackupCodec::Xz ? level >= 0 && level <= 9 : level >= 1 && level <= 22);
}

std::string level_error(BackupCodec codec) {
  return codec == BackupCodec::Xz ? "XZ level must be between 0 and 9" :
                                    "Zstandard level must be between 1 and 22";
}

void setup_image_signals() {
  struct sigaction action{};
  action.sa_handler = stop;
  sigemptyset(&action.sa_mask);
  sigaction(SIGINT, &action, nullptr);
  sigaction(SIGTERM, &action, nullptr);
  sigaction(SIGHUP, &action, nullptr);
  signal(SIGPIPE, SIG_IGN);
}

ssize_t image_read(int fd, void* buf, size_t len) {
  ssize_t n;
  do { n = read(fd, buf, len); } while (n < 0 && errno == EINTR && !interrupted);
  return n;
}

bool image_write(int fd, const void* buf, size_t len) {
  auto data = static_cast<const char*>(buf);
  while (len && !interrupted) {
    ssize_t n = write(fd, data, len);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) {
      if (n == 0) errno = EIO;
      return false;
    }
    data += n;
    len -= static_cast<size_t>(n);
  }
  return len == 0;
}

bool image_read_exact(int fd, void* buf, size_t len) {
  auto data = static_cast<char*>(buf);
  while (len && !interrupted) {
    ssize_t n = image_read(fd, data, len);
    if (n <= 0) return false;
    data += n;
    len -= static_cast<size_t>(n);
  }
  return len == 0;
}

void begin_backup(Display& display, const std::string& input, const std::string& output, std::optional<u64> bytes) {
  display.tty = isatty(STDERR_FILENO) && getenv("TERM") && strcmp(getenv("TERM"), "dumb") != 0;
  display.known = bytes.has_value();
  display.total = bytes.value_or(0);
  display.start = display.last = display.printed = std::chrono::steady_clock::now();
  if (display.tty && !display.silent && display.mode != Display::Json)
    fprintf(stderr, "Backing up %s -> %s\n", input.c_str(), output.c_str());
  display.update(false, true, true);
}

int finish_backup(Display& display, const std::string& message) {
  if (display.known) display.update(true, message.empty() && !interrupted);
  if (interrupted) return 128 + interrupted;
  return message.empty() ? 0 : fail(message);
}

struct BackupFile {
  std::string target, temp;
  struct stat original{};
  bool existed = false;
  Fd fd;

  ~BackupFile() { if (!temp.empty()) unlink(temp.c_str()); }

  std::string create(const std::string& path, const struct stat* input = nullptr) {
    target = path;
    if (target.empty() || target == "-") return "backup output must be a file path";
    existed = lstat(target.c_str(), &original) == 0;
    if (!existed && errno != ENOENT) return error("cannot stat", target);
    if (existed && !S_ISREG(original.st_mode)) return "backup output must be a regular file, not a device or symlink";
    if (existed && input && input->st_dev == original.st_dev && input->st_ino == original.st_ino)
      return "input and output are the same file or device";
    std::string pattern = (fs::path(target).parent_path() / ".xs-backup.XXXXXX").string();
    fd.value = mkstemp(pattern.data());
    if (fd.value < 0) return error("cannot create temporary backup for", target);
    fd.owned = true;
    temp = std::move(pattern);
    if (fcntl(fd.value, F_SETFD, FD_CLOEXEC) < 0) return error("cannot secure backup descriptor for", target);
    return {};
  }

  std::string commit() {
    if (interrupted) return "backup interrupted";
    int rc;
    do { rc = fsync(fd.value); } while (rc < 0 && errno == EINTR && !interrupted);
    if (rc < 0) return error("sync failed on backup for", target);
    struct stat current{};
    if (interrupted) return "backup interrupted";
    if (lstat(target.c_str(), &current) == 0) {
      if (!existed || !S_ISREG(current.st_mode) || current.st_dev != original.st_dev || current.st_ino != original.st_ino)
        return "backup destination changed during transfer";
    } else if (existed || errno != ENOENT) return "backup destination changed during transfer";
    if (rename(temp.c_str(), target.c_str()) < 0) return error("cannot publish backup", target);
    temp.clear();
    return {};
  }
};

std::string backup_source(const std::string& input, bool require_disk, Fd& fd, struct stat& st, u64& size) {
  if (input == "-") return "Zstandard backup input must be a disk or a named file";
  fd.value = open(input.c_str(), O_RDONLY | O_CLOEXEC | O_NONBLOCK);
  if (fd.value < 0) return error("cannot open", input);
  fd.owned = true;
  if (fstat(fd.value, &st)) return error("cannot stat", input);
  if (disk_device(st, input)) {
    size = device_capacity(fd.value);
    return size ? "" : "cannot determine input disk capacity";
  }
  if (require_disk || !S_ISREG(st.st_mode)) return "backup source is not a disk device";
  size = static_cast<u64>(st.st_size);
  return {};
}

// Emit one standard, checksummed Zstandard frame. Don't finish the frame if
// the disk cannot be read in full, so the receiver can't publish a short image.
std::string compress_zstd(int source, int dest, u64 size, int level, size_t block, Display* display) {
  std::unique_ptr<ZSTD_CCtx, decltype(&ZSTD_freeCCtx)> ctx(ZSTD_createCCtx(), ZSTD_freeCCtx);
  if (!ctx) return "cannot allocate Zstandard encoder";
  for (auto result : {ZSTD_CCtx_setParameter(ctx.get(), ZSTD_c_compressionLevel, level),
                      ZSTD_CCtx_setParameter(ctx.get(), ZSTD_c_checksumFlag, 1),
                      ZSTD_CCtx_setPledgedSrcSize(ctx.get(), size)})
    if (ZSTD_isError(result)) return std::string("cannot configure Zstandard: ") + ZSTD_getErrorName(result);
  std::vector<char> input(block), output(ZSTD_CStreamOutSize());
  u64 remain = size;
  while (!interrupted) {
    ssize_t n = remain ? image_read(source, input.data(), std::min<u64>(input.size(), remain)) : 0;
    if (n < 0) return error("read failed on", "backup source");
    if (remain && !n) return "backup source ended before its detected size";
    ZSTD_EndDirective mode = remain ? ZSTD_e_continue : ZSTD_e_end;
    ZSTD_inBuffer in{input.data(), static_cast<size_t>(n), 0};
    size_t pending;
    do {
      ZSTD_outBuffer out{output.data(), output.size(), 0};
      pending = ZSTD_compressStream2(ctx.get(), &out, &in, mode);
      if (ZSTD_isError(pending)) return std::string("Zstandard encode failed: ") + ZSTD_getErrorName(pending);
      if (!image_write(dest, output.data(), out.pos)) return error("write failed on", "backup stream");
    } while (!interrupted && (in.pos < in.size || (mode == ZSTD_e_end && pending)));
    if (interrupted) break;
    if (mode == ZSTD_e_end) return {};
    remain -= static_cast<u64>(n);
    if (display) { display->done += static_cast<u64>(n); display->update(); }
  }
  return "backup interrupted";
}

bool send_backup_header(int dest, u64 size, BackupCodec codec) {
  std::array<unsigned char, 16> header{};
  auto magic = codec == BackupCodec::Xz ? BACKUP_XZ : BACKUP_ZSTD;
  std::copy(magic.begin(), magic.end(), header.begin());
  for (size_t n = 0; n != 8; ++n) header[8 + n] = (size >> (n * 8)) & 255;
  return image_write(dest, header.data(), header.size());
}

bool read_backup_header(int source, u64& size, BackupCodec& codec) {
  std::array<unsigned char, 16> header{};
  if (!image_read_exact(source, header.data(), header.size())) return false;
  if (std::equal(BACKUP_XZ.begin(), BACKUP_XZ.end(), header.begin())) codec = BackupCodec::Xz;
  else if (std::equal(BACKUP_ZSTD.begin(), BACKUP_ZSTD.end(), header.begin())) codec = BackupCodec::Zstd;
  else return false;
  size = 0;
  for (size_t n = 0; n != 8; ++n) size |= static_cast<u64>(header[8 + n]) << (n * 8);
  return true;
}

// Check frame completion, checksum and uncompressed length while retaining the
// compressed bytes verbatim in the staged output. The header stays on the wire.
std::string receive_zstd(int source, BackupFile& file, u64 size, Display* display) {
  std::unique_ptr<ZSTD_DCtx, decltype(&ZSTD_freeDCtx)> ctx(ZSTD_createDCtx(), ZSTD_freeDCtx);
  if (!ctx) return "cannot allocate Zstandard decoder";
  std::vector<char> input(ZSTD_DStreamInSize()), output(ZSTD_DStreamOutSize());
  u64 done = 0;
  bool ended = false;
  while (!interrupted) {
    ssize_t n = image_read(source, input.data(), input.size());
    if (n < 0) return error("read failed on", "SSH backup stream");
    if (n == 0) break;
    if (ended) return "unexpected trailing bytes in SSH backup";
    ZSTD_inBuffer in{input.data(), static_cast<size_t>(n), 0};
    bool flush;
    do {
      ZSTD_outBuffer out{output.data(), output.size(), 0};
      size_t pending = ZSTD_decompressStream(ctx.get(), &out, &in);
      if (ZSTD_isError(pending)) return std::string("invalid Zstandard backup: ") + ZSTD_getErrorName(pending);
      if (out.pos > size - done) return "SSH backup exceeds the reported source size";
      done += out.pos;
      if (pending == 0) {
        if (in.pos != in.size) return "unexpected trailing bytes in SSH backup";
        ended = true;
        break;
      }
      flush = out.pos == out.size;
    } while (in.pos < in.size || flush);
    if (!image_write(file.fd.value, input.data(), static_cast<size_t>(n))) return error("write failed on", file.temp);
    if (display) { display->done = done; display->update(); }
  }
  if (interrupted) return "backup interrupted";
  if (!ended || done != size) return "incomplete SSH backup (Zstandard frame or source data missing)";
  return {};
}

// A local codec process can read/write a pipe or the provisional backup file.
// Its exit status is checked before the output can be published.
struct CodecChild {
  pid_t pid = -1;
  ~CodecChild() { if (pid > 0) wait(true); }

  bool launch(std::vector<std::string> args, int input, int output, const fs::path& directory = {}) {
    std::vector<char*> argv;
    for (auto& arg : args) argv.push_back(arg.data());
    argv.push_back(nullptr);
    pid = fork();
    if (!pid) {
      signal(SIGPIPE, SIG_DFL);
      if (args.front() == "xz") { unsetenv("XZ_DEFAULTS"); unsetenv("XZ_OPT"); }
      if ((input >= 0 && dup2(input, STDIN_FILENO) < 0) ||
          (output >= 0 && dup2(output, STDOUT_FILENO) < 0) ||
          (!directory.empty() && chdir(directory.c_str()) < 0)) {
        perror("xs: cannot set up codec");
        _exit(126);
      }
      execvp(argv[0], argv.data());
      fprintf(stderr, "xs: cannot run %s: %s\n", argv[0], strerror(errno));
      _exit(127);
    }
    return pid > 0;
  }

  bool wait(bool cancel = false) {
    if (pid <= 0) return false;
    int status = 0;
    pid_t result;
    do {
      if (cancel || interrupted) kill(pid, SIGTERM);
      result = waitpid(pid, &status, 0);
    } while (result < 0 && errno == EINTR);
    pid = -1;
    return result > 0 && WIFEXITED(status) && WEXITSTATUS(status) == 0;
  }
};

bool codec_pipe(Fd& reader, Fd& writer) {
  int ends[2];
  if (pipe(ends) < 0) return false;
  reader.value = ends[0]; reader.owned = true;
  writer.value = ends[1]; writer.owned = true;
  return fcntl(reader.value, F_SETFD, FD_CLOEXEC) == 0 &&
         fcntl(writer.value, F_SETFD, FD_CLOEXEC) == 0;
}

std::string compress_xz(int source, int dest, u64 size, int level, size_t block, Display* display) {
  Fd reader, writer;
  if (!codec_pipe(reader, writer)) return error("cannot create pipe for", "XZ encoder");
  CodecChild encoder;
  if (!encoder.launch({"xz", "--format=xz", "--stdout", "--threads=1", "--check=crc64", "--no-adjust",
                       "-" + std::to_string(level)}, reader.value, dest))
    return error("cannot start", "XZ encoder");
  reader.reset();
  std::vector<char> input(block);
  for (u64 remain = size; remain && !interrupted;) {
    ssize_t n = image_read(source, input.data(), std::min<u64>(input.size(), remain));
    if (n < 0) return error("read failed on", "backup source");
    if (!n) return "backup source ended before its detected size";
    if (!image_write(writer.value, input.data(), static_cast<size_t>(n))) return error("write failed on", "XZ encoder");
    remain -= static_cast<u64>(n);
    if (display) { display->done += static_cast<u64>(n); display->update(); }
  }
  writer.reset();
  return encoder.wait(interrupted) ? "" : "XZ encoding failed";
}

std::string compress_backup(int source, int dest, u64 size, int level, size_t block,
                            Display* display, BackupCodec codec) {
  if (codec == BackupCodec::Xz) return compress_xz(source, dest, size, level, block, display);
  return compress_zstd(source, dest, size, level, block, display);
}

// xz verifies the stream checksum when decoding. Validate from the staged
// compressed file and count the decoded bytes without a second output file.
std::string receive_xz(int source, BackupFile& file, u64 size, Display* display) {
  std::vector<char> buffer(256 * 1024);
  if (display) { display->known = false; display->receiving = true; }
  while (!interrupted) {
    ssize_t n = image_read(source, buffer.data(), buffer.size());
    if (n < 0) return error("read failed on", "SSH backup stream");
    if (!n) break;
    if (!image_write(file.fd.value, buffer.data(), static_cast<size_t>(n))) return error("write failed on", file.temp);
    if (display) { display->done += static_cast<u64>(n); display->update(); }
  }
  if (interrupted) return "backup interrupted";
  if (lseek(file.fd.value, 0, SEEK_SET) < 0) return error("cannot seek in", file.temp);
  Fd reader, writer;
  if (!codec_pipe(reader, writer)) return error("cannot create pipe for", "XZ decoder");
  CodecChild decoder;
  if (!decoder.launch({"xz", "--format=xz", "--decompress", "--stdout", "--threads=1"},
                      file.fd.value, writer.value))
    return error("cannot start", "XZ decoder");
  writer.reset();
  u64 done = 0;
  if (display) {
    display->known = true; display->receiving = false; display->verifying = true;
    display->done = display->last_done = 0;
    display->rate = 0;
    display->last = std::chrono::steady_clock::now();
    display->update(false, true, true);
  }
  while (!interrupted) {
    ssize_t n = image_read(reader.value, buffer.data(), buffer.size());
    if (n < 0) return error("read failed on", "XZ decoder");
    if (!n) break;
    if (static_cast<u64>(n) > size - done) return "XZ backup exceeds the reported source size";
    done += static_cast<u64>(n);
    if (display) { display->done = done; display->update(); }
  }
  reader.reset();
  if (!decoder.wait() || done != size) return "incomplete or invalid XZ backup";
  if (display) display->verifying = false;
  return {};
}

std::string receive_backup(int source, BackupFile& file, u64 size, Display* display, BackupCodec codec) {
  if (codec == BackupCodec::Xz) return receive_xz(source, file, size, display);
  return receive_zstd(source, file, size, display);
}

struct BackupPeer {
  Fd send, receive;
  pid_t pid = -1;
  ~BackupPeer() { if (pid > 0) wait(true); }

  bool wait(bool cancel = false) {
    if (pid < 0) return false;
    send.reset();
    receive.reset();
    int status = 0;
    pid_t result;
    do {
      if (cancel || interrupted) kill(pid, SIGTERM);
      result = waitpid(pid, &status, 0);
    } while (result < 0 && errno == EINTR);
    pid = -1;
    return result > 0 && WIFEXITED(status) && WEXITSTATUS(status) == 0;
  }

  std::string launch(const RemoteSpec& remote, const std::string& shell, const std::string& program,
                     const std::vector<std::string>& args) {
    auto command = split_shell_words(shell.empty() ? remote_shell_command() : shell, "disk backup remote shell");
    auto helper = split_shell_words(program.empty() ? "xs" : program, "disk backup remote xs");
    if (command.empty() || helper.empty()) return "empty disk backup remote command";
    std::string remote_command;
    helper.insert(helper.end(), args.begin(), args.end());
    for (const auto& arg : helper) {
      if (!remote_command.empty()) remote_command += ' ';
      remote_command += shell_quote(arg);
    }
    command.push_back("--");
    command.push_back(remote.has_user ? remote.user + "@" + remote.host : remote.host);
    command.push_back(std::move(remote_command));
    std::vector<char*> argv;
    for (auto& arg : command) argv.push_back(arg.data());
    argv.push_back(nullptr);
    int incoming[2], outgoing[2];
    if (pipe(incoming)) return error("cannot create pipe for", "SSH backup");
    Fd reader{incoming[0], true};
    receive.value = incoming[1];  // child stdout until fork succeeds
    receive.owned = true;
    if (pipe(outgoing)) return error("cannot create pipe for", "SSH backup");
    Fd child_input{outgoing[0], true};
    send.value = outgoing[1];
    send.owned = true;
    pid = fork();
    if (pid < 0) return error("cannot start", "SSH backup");
    if (!pid) {
      signal(SIGPIPE, SIG_DFL);
      if (dup2(child_input.value, STDIN_FILENO) < 0 || dup2(receive.value, STDOUT_FILENO) < 0) _exit(126);
      for (int fd : {child_input.value, receive.value, send.value, reader.value})
        if (fd > STDERR_FILENO) close(fd);
      execvp(argv[0], argv.data());
      perror("xs dd: cannot start SSH");
      _exit(127);
    }
    receive.reset();
    receive.value = reader.value;
    receive.owned = true;
    reader.owned = false;
    return {};
  }
};

int backup_local(const std::string& input, const std::string& output, int level, size_t block,
                 Display display, bool require_disk, BackupCodec codec) {
  setup_image_signals();
  Fd source;
  struct stat st{};
  u64 size = 0;
  auto message = backup_source(input, require_disk, source, st, size);
  BackupFile file;
  if (message.empty()) message = file.create(output, &st);
  if (message.empty()) {
    begin_backup(display, input, output, size);
    message = compress_backup(source.value, file.fd.value, size, level, block, &display, codec);
    if (message.empty()) {
      display.syncing = true;
      display.update(false, true, true);
      message = file.commit();
    }
  }
  return finish_backup(display, message);
}

int backup_over_ssh(const std::string& input, const std::string& output, const RemoteSpec& remote,
                    bool pull, int level, Display display, const std::string& shell, const std::string& program,
                    BackupCodec codec) {
  setup_image_signals();
  BackupPeer peer;
  u64 size = 0;
  std::string message;
  if (pull) {
    std::vector<std::string> args{"--disk-backup-send", std::to_string(level), remote.path};
    if (codec == BackupCodec::Xz) args.emplace_back("xz");
    message = peer.launch(remote, shell, program, args);
    if (message.empty()) {
      peer.send.reset();
      BackupCodec incoming;
      if (!read_backup_header(peer.receive.value, size, incoming) || incoming != codec)
        message = "remote xs did not start the requested disk backup";
    }
    BackupFile file;
    if (message.empty()) message = file.create(output);
    if (message.empty()) {
      begin_backup(display, input, output, size);
      message = receive_backup(peer.receive.value, file, size, &display, codec);
      if (message.empty() && !peer.wait()) message = "remote disk backup failed";
      if (message.empty()) {
        display.syncing = true;
        display.update(false, true, true);
        message = file.commit();
      }
    }
  } else {
    Fd source;
    struct stat st{};
    message = backup_source(input, true, source, st, size);
    if (message.empty()) message = peer.launch(remote, shell, program, {"--disk-backup-receive", remote.path});
    if (message.empty() && !send_backup_header(peer.send.value, size, codec)) message = "cannot start SSH backup stream";
    if (message.empty()) {
      begin_backup(display, input, output, size);
      message = compress_backup(source.value, peer.send.value, size, level, IMAGE_BLOCK, &display, codec);
      peer.send.reset();
      if (message.empty()) {
        display.syncing = true;
        display.update(false, true, true);
        std::array<char, BACKUP_OK.size()> ack{};
        bool saved = image_read_exact(peer.receive.value, ack.data(), ack.size()) &&
                     std::string_view(ack.data(), ack.size()) == BACKUP_OK;
        if (!peer.wait() || !saved) message = "remote xs did not confirm the backup";
      }
    }
  }
  if (!message.empty()) peer.wait(true);
  return finish_backup(display, message);
}

std::string_view archive_format(BackupCodec codec) {
  return codec == BackupCodec::Xz ? "tar.xz" : "tar.zst";
}

std::string escape_glob(const std::string& path) {
  std::string pattern;
  for (char c : path) {
    if (std::string_view("[]{}*?\\").find(c) != std::string_view::npos) pattern += '\\';
    pattern += c;
  }
  return pattern;
}

std::string start_folder_encoder(CodecChild& encoder, const std::string& input, BackupCodec codec,
                                 int level, int output, bool quiet, const BackupFile* file = nullptr) {
  std::error_code ec;
  auto source = fs::canonical(input, ec);
  if (ec || !fs::is_directory(source, ec)) return "folder archive source must be a readable directory";
  auto executable = executable_path();
  auto xc = fs::absolute(fs::path(executable), ec).parent_path() / "xc";
  if (executable.empty() || ec || access(xc.c_str(), X_OK))
    return "folder archives require xc next to xs (build with the xc submodule initialized)";
  auto directory = source == source.root_path() ? source : source.parent_path();
  auto name = source == directory ? fs::path(".") : source.filename();
  std::vector<std::string> args{xc.string(), "--create", "--format", std::string(archive_format(codec)),
                                "--level", std::to_string(level)};
  if (quiet) args.emplace_back("--quiet");
  if (codec == BackupCodec::Zstd && level > 19) args.emplace_back("--ultra");
  if (file) {
    // xc sees stdout, so tell it about any final/staged output paths that it
    // could otherwise walk as input when archiving the current directory.
    for (const auto& path : {file->target, file->temp}) {
      auto absolute = fs::absolute(path, ec);
      if (ec) return "cannot resolve archive destination: " + ec.message();
      auto canonical = fs::weakly_canonical(absolute, ec);
      if (ec) return "cannot resolve archive destination: " + ec.message();
      auto relative = canonical.lexically_relative(source);
      if (!relative.empty() && !relative.is_absolute() && *relative.begin() != "..") {
        args.emplace_back("--exclude");
        args.push_back(escape_glob((name / relative).lexically_normal().generic_string()));
      }
    }
  }
  args.insert(args.end(), {"--", name.string(), "-"});
  if (!encoder.launch(std::move(args), -1, output, directory)) return error("cannot start", xc.string());
  return {};
}

int folder_local(const std::string& input, const std::string& output, BackupCodec codec,
                 int level, Display display) {
  setup_image_signals();
  BackupFile file;
  auto message = file.create(output);
  CodecChild encoder;
  if (message.empty())
    message = start_folder_encoder(encoder, input, codec, level, file.fd.value,
                                   display.mode == Display::Off || display.mode == Display::Json, &file);
  if (message.empty() && !encoder.wait()) message = "xc did not finish the folder archive";
  if (message.empty()) {
    struct stat st{};
    if (fstat(file.fd.value, &st)) message = error("cannot stat archive for", output);
    else {
      begin_backup(display, input, output, static_cast<u64>(st.st_size));
      display.done = display.total;
      message = file.commit();
    }
  }
  return finish_backup(display, message);
}

constexpr std::string_view FOLDER_XZ = "XSARCTX1", FOLDER_ZSTD = "XSARCTZ1";
constexpr size_t ARCHIVE_CHUNK = 256 * 1024;
std::string_view folder_magic(BackupCodec codec) { return codec == BackupCodec::Xz ? FOLDER_XZ : FOLDER_ZSTD; }

bool archive_size(int dest, uint32_t size) {
  std::array<unsigned char, 4> bytes{};
  for (size_t i = 0; i < bytes.size(); ++i) bytes[i] = (size >> (i * 8)) & 255;
  return image_write(dest, bytes.data(), bytes.size());
}

std::string stream_folder(const std::string& input, BackupCodec codec, int level, int dest, Display* display) {
  Fd read_end, write_end;
  if (!codec_pipe(read_end, write_end)) return error("cannot create pipe for", "xc");
  CodecChild encoder;
  auto message = start_folder_encoder(encoder, input, codec, level, write_end.value, true);
  if (!message.empty()) return message;
  write_end.reset();
  auto magic = folder_magic(codec);
  if (!image_write(dest, magic.data(), magic.size())) return "cannot send folder archive header";
  std::vector<char> buffer(ARCHIVE_CHUNK);
  while (!interrupted) {
    ssize_t n = image_read(read_end.value, buffer.data(), buffer.size());
    if (n < 0) return error("cannot read archive from", "xc");
    if (!n) break;
    if (!archive_size(dest, static_cast<uint32_t>(n)) || !image_write(dest, buffer.data(), static_cast<size_t>(n)))
      return "cannot send folder archive data";
    if (display) { display->done += static_cast<u64>(n); display->update(); }
  }
  read_end.reset();
  if (!encoder.wait()) return "xc did not finish the folder archive";
  // EOF by itself cannot commit. The final zero-sized record is emitted only
  // after xc has completed the archive successfully.
  return archive_size(dest, 0) ? "" : "cannot finish the folder archive stream";
}

std::string receive_folder(int source, BackupFile& file, BackupCodec codec, Display* display) {
  auto magic = folder_magic(codec);
  std::array<char, FOLDER_XZ.size()> header{};
  if (!image_read_exact(source, header.data(), header.size()) ||
      std::string_view(header.data(), header.size()) != magic) return "invalid folder archive header";
  std::vector<char> buffer(ARCHIVE_CHUNK);
  bool have_data = false;
  while (!interrupted) {
    std::array<unsigned char, 4> bytes{};
    if (!image_read_exact(source, bytes.data(), bytes.size())) return "incomplete folder archive";
    uint32_t n = 0;
    for (size_t i = 0; i < bytes.size(); ++i) n |= static_cast<uint32_t>(bytes[i]) << (i * 8);
    if (n == 0) {
      char extra;
      return have_data && !interrupted && image_read(source, &extra, 1) == 0 ? "" : "invalid end of folder archive stream";
    }
    if (n > buffer.size() || !image_read_exact(source, buffer.data(), n)) return "invalid folder archive chunk";
    if (!image_write(file.fd.value, buffer.data(), n)) return error("cannot write archive for", file.target);
    have_data = true;
    if (display) { display->done += n; display->update(); }
  }
  return "folder archive interrupted";
}

int folder_over_ssh(const std::string& input, const std::string& output, const RemoteSpec& remote, bool pull,
                    BackupCodec codec, int level, Display display, const std::string& shell,
                    const std::string& program) {
  setup_image_signals();
  BackupPeer peer;
  std::string format(archive_format(codec));
  std::string message;
  begin_backup(display, input, output, std::nullopt);
  if (pull) {
    BackupFile file;
    message = file.create(output);
    if (message.empty())
      message = peer.launch(remote, shell, program, {"--folder-archive-send", format, std::to_string(level), remote.path});
    if (message.empty()) {
      peer.send.reset();
      message = receive_folder(peer.receive.value, file, codec, &display);
    }
    if (message.empty() && !peer.wait()) message = "remote xs did not finish the folder archive";
    if (message.empty()) message = file.commit();
  } else {
    message = peer.launch(remote, shell, program, {"--folder-archive-receive", format, remote.path});
    if (message.empty()) message = stream_folder(input, codec, level, peer.send.value, &display);
    if (message.empty()) {
      peer.send.reset();
      std::array<char, BACKUP_OK.size()> ack{};
      bool saved = image_read_exact(peer.receive.value, ack.data(), ack.size()) &&
                   std::string_view(ack.data(), ack.size()) == BACKUP_OK;
      if (!peer.wait() || !saved) message = "remote xs did not confirm the folder archive";
    }
  }
  if (!message.empty()) peer.wait(true);
  display.total = display.done;
  display.known = true;
  return finish_backup(display, message);
}

bool path_is_directory(const std::string& path) {
  struct stat st{};
  return stat(path.c_str(), &st) == 0 && S_ISDIR(st.st_mode);
}

bool path_is_disk(const std::string& path) {
  struct stat st{};
  return path != "-" && stat(path.c_str(), &st) == 0 && disk_device(st, path);
}

} // namespace

std::optional<int> try_disk_copy(int argc, char** argv) {
  std::vector<std::string> paths, options;
  bool positional_only = false;
  for (int i = 0; i < argc; ++i) {
    std::string_view arg(argv[i]);
    if (!positional_only && arg == "--") positional_only = true;
    else if (!positional_only && (arg == "-e" || arg == "--rsh" || arg == "--rsync-path")) {
      auto key = arg == "-e" ? "--rsh" : arg;
      options.push_back(std::string(key) + "=" + (i + 1 < argc ? argv[++i] : ""));
    } else if (!positional_only && arg.size() > 1 && arg.front() == '-') options.emplace_back(arg);
    else paths.emplace_back(arg);
  }
  if (paths.size() != 2) return std::nullopt;
  auto numeric = [](std::string_view arg) {
    return arg.size() > 1 && arg.front() == '-' && arg.substr(1).find_first_not_of("0123456789") == std::string_view::npos;
  };
  bool explicit_level = std::any_of(options.begin(), options.end(), numeric);
  bool input_disk = path_is_disk(paths[0]), output_disk = path_is_disk(paths[1]);
  bool local_folder = !input_disk && path_is_directory(paths[0]);
  auto source = input_disk || local_folder ? RemoteSpec{} : parse_remote_spec(paths[0]);
  auto dest = output_disk ? RemoteSpec{} : parse_remote_spec(paths[1]);
  auto output_name = lower_ascii(dest.remote ? dest.path : paths[1]);
  bool xz = output_name.ends_with(".xz"), zstd = output_name.ends_with(".zst");
  bool tar = output_name.ends_with(".tar.xz") || output_name.ends_with(".tar.zst");
  // Without a level or an explicit directory slash, a remote path might be
  // an existing archive the user wants to transfer, not a directory to pack.
  bool folder = tar && !input_disk && !output_disk &&
                (local_folder || explicit_level || (source.remote && source.path.ends_with('/')));
  // Non-archive options still go to the regular sync parser when no numeric
  // compression level was supplied and neither endpoint is a disk.
  if (folder && !explicit_level &&
      std::any_of(options.begin(), options.end(), [](std::string_view opt) {
        return opt != "--progress" && opt != "--progress=json" && opt != "--no-progress" &&
               !opt.starts_with("--rsh=") && !opt.starts_with("--rsync-path=");
      })) return std::nullopt;
  bool remote_device = source.remote && !folder && (source.path.starts_with("/dev/") || explicit_level);
  bool missing_local_device = !source.remote && !local_folder && explicit_level && paths[0].starts_with("/dev/");
  if (!input_disk && !output_disk && !folder && !missing_local_device &&
      !(remote_device && (xz || zstd || explicit_level))) return std::nullopt;
  if (source.daemon || dest.daemon || (source.remote && dest.remote))
    return fail("archives and disk backups support at most one SSH endpoint");
  if (input_disk && tar) return fail("a raw disk backup needs .xz or .zst, not a tar archive suffix");

  std::vector<std::string> args{"if=" + paths[0], "of=" + paths[1], "bs=4M"};
  if (output_disk) args.emplace_back("--unpack");
  std::string shell, program;
  Display display;
  BackupCodec codec = xz ? BackupCodec::Xz : BackupCodec::Zstd;
  int level = xz ? 6 : ZSTD_CLEVEL_DEFAULT;
  bool backup = (xz || zstd) && !output_disk && (input_disk || remote_device || missing_local_device);
  for (const auto& option : options) {
    if (numeric(option)) {
      if (!backup && !folder) return fail("a compression level requires a disk backup or a .tar.xz/.tar.zst folder archive");
      if (!compression_level(std::string_view(option).substr(1), level, codec)) return fail(level_error(codec));
      continue;
    }
    if ((backup || folder) && (source.remote || dest.remote)) {
      if (option.starts_with("--rsh=")) { shell = option.substr(6); continue; }
      if (option.starts_with("--rsync-path=")) { program = option.substr(13); continue; }
    }
    if (option == "--progress") display.mode = Display::On;
    else if (option == "--progress=json") display.mode = Display::Json;
    else if (option == "--no-progress") display.mode = Display::Off;
    else if (option != "--yes" || folder) return fail("unsupported imaging or archive option " + option + " (see xs --help)");
    args.push_back(option);
  }
  if (folder) {
    if (source.remote || dest.remote)
      return folder_over_ssh(paths[0], paths[1], source.remote ? source : dest, source.remote,
                             codec, level, display, shell, program);
    return folder_local(paths[0], paths[1], codec, level, display);
  }
  if (backup) {
    if (source.remote || dest.remote)
      return backup_over_ssh(paths[0], paths[1], source.remote ? source : dest, source.remote, level, display, shell, program, codec);
    return backup_local(paths[0], paths[1], level, IMAGE_BLOCK, display, true, codec);
  }
  if (source.remote || dest.remote) return fail("only .xz and .zst disk backups support SSH");

  std::vector<char*> raw;
  for (auto& arg : args) raw.push_back(arg.data());
  return run_dd(static_cast<int>(raw.size()), raw.data());
}

int run_disk_backup_peer(bool send, int argc, char** argv) {
  if ((!send && argc != 1) || (send && argc != 2 && (argc != 3 || std::string_view(argv[2]) != "xz")))
    return fail("invalid disk backup peer arguments");
  setup_image_signals();
  std::string message;
  u64 size = 0;
  if (send) {
    int level = 0;
    BackupCodec codec = argc == 3 ? BackupCodec::Xz : BackupCodec::Zstd;
    if (!compression_level(argv[0], level, codec)) return fail(level_error(codec));
    Fd source;
    struct stat st{};
    message = backup_source(argv[1], true, source, st, size);
    if (message.empty() && !send_backup_header(STDOUT_FILENO, size, codec)) message = "cannot send disk backup header";
    if (message.empty()) message = compress_backup(source.value, STDOUT_FILENO, size, level, IMAGE_BLOCK, nullptr, codec);
  } else {
    BackupFile file;
    BackupCodec codec = BackupCodec::Zstd;
    if (!read_backup_header(STDIN_FILENO, size, codec)) message = "invalid disk backup header";
    if (message.empty()) message = file.create(argv[0]);
    if (message.empty()) message = receive_backup(STDIN_FILENO, file, size, nullptr, codec);
    if (message.empty()) message = file.commit();
    if (message.empty() && !image_write(STDOUT_FILENO, BACKUP_OK.data(), BACKUP_OK.size()))
      message = "cannot confirm saved backup";
  }
  Display display;
  return finish_backup(display, message);
}

int run_folder_archive_peer(bool send, int argc, char** argv) {
  if (argc != (send ? 3 : 2)) return fail("invalid folder archive peer arguments");
  std::string_view format(argv[0]);
  if (format != "tar.xz" && format != "tar.zst") return fail("unsupported folder archive format");
  BackupCodec codec = format == "tar.xz" ? BackupCodec::Xz : BackupCodec::Zstd;
  setup_image_signals();
  std::string message;
  if (send) {
    int level = 0;
    if (!compression_level(argv[1], level, codec)) return fail(level_error(codec));
    message = stream_folder(argv[2], codec, level, STDOUT_FILENO, nullptr);
  } else {
    BackupFile file;
    message = file.create(argv[1]);
    if (message.empty()) message = receive_folder(STDIN_FILENO, file, codec, nullptr);
    if (message.empty()) message = file.commit();
    if (message.empty() && !image_write(STDOUT_FILENO, BACKUP_OK.data(), BACKUP_OK.size()))
      message = "cannot confirm saved folder archive";
  }
  Display display;
  return finish_backup(display, message);
}

int run_dd(int argc, char** argv) {
  std::string input, output;
  u64 block = 512, count = 0, skip = 0, seek = 0;
  bool has_count = false, notrunc = false, yes = false, unpack = false;
  int backup_level = -1;
  BackupCodec codec = BackupCodec::Zstd;
  Display display;
  for (int i = 0; i < argc; ++i) {
    std::string_view arg(argv[i]);
    if (arg == "--help" || arg == "-h") { help(); return 0; }
    if (arg == "--yes") { yes = true; continue; }
    if (arg == "--unpack") { unpack = true; continue; }
    if (arg.starts_with("--zstd=") || arg.starts_with("--xz=")) {
      codec = arg.starts_with("--xz=") ? BackupCodec::Xz : BackupCodec::Zstd;
      if (!compression_level(arg.substr(arg.find('=') + 1), backup_level, codec)) return fail(level_error(codec));
      continue;
    }
    if (arg == "--progress") { display.mode = Display::On; display.silent = false; continue; }
    if (arg == "--progress=json") { display.mode = Display::Json; display.silent = false; continue; }
    if (arg == "--no-progress") { display.mode = Display::Off; display.silent = false; continue; }
    size_t equal = arg.find('=');
    if (equal == std::string_view::npos) return fail("unknown operand: " + std::string(arg));
    std::string_view key = arg.substr(0, equal), value = arg.substr(equal + 1);
    if (key == "if") input = value;
    else if (key == "of") output = value;
    else if (key == "bs" || key == "count" || key == "skip" || key == "seek") {
      u64 parsed = 0;
      if (!parse_number(value, parsed)) return fail("invalid " + std::string(key) + " value");
      if (key == "bs") block = parsed;
      else if (key == "count") count = parsed, has_count = true;
      else if (key == "skip") skip = parsed;
      else seek = parsed;
    } else if (key == "status") {
      if (value == "progress") display.mode = Display::On, display.silent = false;
      else if (value == "none") display.mode = Display::Off, display.silent = true;
      else return fail("status supports progress or none");
    } else if (key == "conv") {
      if (value.empty()) return fail("conv supports fsync and notrunc");
      while (!value.empty()) {
        size_t comma = value.find(',');
        std::string_view item = value.substr(0, comma);
        if (item == "notrunc") notrunc = true;
        else if (item != "fsync") return fail("conv supports fsync and notrunc");
        if (comma == std::string_view::npos) break;
        value.remove_prefix(comma + 1);
        if (value.empty()) return fail("conv supports fsync and notrunc");
      }
    } else return fail("unknown operand: " + std::string(key));
  }
  if (input.empty() || output.empty()) return fail("if=IMAGE and of=OUTPUT are required (see xs dd --help)");
  if (!block || block > MAX_BLOCK) return fail("bs must be between 1 and 64 MiB");
  if (backup_level >= 0) {
    if (unpack || notrunc || skip || seek || has_count)
      return fail("--xz and --zstd cannot be combined with --unpack, count, skip, seek, or conv=notrunc");
    return backup_local(input, output, backup_level, static_cast<size_t>(block), display, false, codec);
  }
  u64 skip_bytes = 0, seek_bytes = 0, count_bytes = 0;
  if (!mul(skip, block, skip_bytes) || !mul(seek, block, seek_bytes) ||
      (has_count && !mul(count, block, count_bytes))) return fail("block offset or count is too large");
  setup_image_signals();

  Fd src{input == "-" ? STDIN_FILENO : open(input.c_str(), O_RDONLY | O_CLOEXEC), input != "-"};
  if (src.value < 0) return fail(error("cannot open", input));
  struct stat source{};
  if (fstat(src.value, &source)) return fail(error("cannot stat", input));
  if (S_ISDIR(source.st_mode)) return fail("input is a directory");

  bool source_disk = disk_device(source, input);
  u64 source_capacity = source_disk ? device_capacity(src.value) : 0;
  if (source_disk && !source_capacity) return fail("cannot determine input disk capacity");

  struct stat original{};
  bool existed = false;
  if (output != "-") {
    existed = stat(output.c_str(), &original) == 0;
    if (!existed && errno != ENOENT) return fail(error("cannot stat", output));
    if (existed) {
      if (source.st_dev == original.st_dev && source.st_ino == original.st_ino)
        return fail("input and output are the same file or device");
      if (!S_ISREG(original.st_mode) && !disk_device(original, output))
        return fail("output must be a regular file or disk device");
    }
  }

  Staging stage;
  Fd decoded;
  struct stat payload = source;
  int data_fd = src.value;
  display.tty = isatty(STDERR_FILENO) && getenv("TERM") && strcmp(getenv("TERM"), "dumb") != 0;
  if (unpack && input != "-" && S_ISREG(source.st_mode)) {
    char prefix[512];
    ssize_t n;
    do { n = pread(src.value, prefix, sizeof prefix, 0); } while (n < 0 && errno == EINTR && !interrupted);
    if (interrupted) return 128 + interrupted;
    if (n < 0) return fail(error("cannot read", input));
    auto alias = archive_alias(input, std::string_view(prefix, static_cast<size_t>(n)));
    if (!alias.empty()) {
      bool show_xc = display.tty && display.mode != Display::Off && display.mode != Display::Json && !display.silent;
      if (show_xc) fprintf(stderr, "Unpacking %s with xc\n", input.c_str());
      if (display.mode == Display::Json && !display.silent) {
        display.unpacking = true;
        display.update(false, true, true);
        display.unpacking = false;
      }
      auto message = unpack_image(stage, src.value, alias, show_xc, decoded);
      if (interrupted) return 128 + interrupted;
      if (!message.empty()) return fail(message);
      if (fstat(decoded.value, &payload)) return fail(error("cannot stat extracted image from", input));
      if (!S_ISREG(payload.st_mode)) return fail("extracted image is not a regular file");
      data_fd = decoded.value;
    }
  }

  if (interrupted) return 128 + interrupted;
  int output_flags = O_WRONLY | O_CLOEXEC | (existed ? 0 : O_CREAT | O_EXCL);
#ifdef __linux__
  if (existed && disk_device(original, output)) output_flags |= O_EXCL;
#endif
  Fd dst{output == "-" ? STDOUT_FILENO : open(output.c_str(), output_flags, 0666), output != "-"};
  if (dst.value < 0) return fail(error("cannot open", output));
  struct stat target{};
  if (fstat(dst.value, &target)) return fail(error("cannot stat", output));
  if (!S_ISREG(target.st_mode) && !disk_device(target, output) && output != "-") return fail("output must be a regular file or disk device");
  if (source.st_dev == target.st_dev && source.st_ino == target.st_ino) return fail("input and output are the same file or device");
  if (source_disk && disk_device(target, output) && same_disk(source, target, input, output))
    return fail("input and output are the same disk device");
  if (existed && (original.st_dev != target.st_dev || original.st_ino != target.st_ino))
    return fail("output changed while opening it");
  bool disk = disk_device(target, output);
  if (source_disk || S_ISREG(payload.st_mode)) {
    u64 available = source_disk ? source_capacity : (u64)std::max<off_t>(0, payload.st_size);
    display.total = available > skip_bytes ? available - skip_bytes : 0;
    if (has_count) display.total = std::min(display.total, count_bytes);
    display.known = true;
  } else if (has_count) { display.total = count_bytes; display.known = true; }
  if (disk) {
    u64 capacity = device_capacity(dst.value);
    if (!capacity) return fail("cannot determine output disk capacity");
    if (seek_bytes > capacity || (display.known && display.total > capacity - seek_bytes))
      return fail("image or output offset exceeds disk capacity");
  }
#ifdef __linux__
  if (disk && mounted_disk(target, output)) return fail("output disk is mounted or its mount state cannot be verified; unmount it first");
#endif
  if (disk && !yes && !confirm_disk(output)) return fail("disk write was not confirmed (use --yes for unattended runs)");
#ifdef __APPLE__
  // diskutil follows APFS containers to their synthesized volumes, which may
  // have a different disk number from the physical USB device.
  if (disk && (!unmount_disk(output) || mounted_disk(target, output)))
    return fail("could not unmount all output disk volumes");
#endif
  if (interrupted) return 128 + interrupted;
  if (skip_bytes) {
    if (lseek(data_fd, (off_t)skip_bytes, SEEK_CUR) < 0) {
      if (errno != ESPIPE) return fail(error("cannot skip in", input));
      std::vector<char> discard(std::min<u64>(block, 1024 * 1024));
      while (skip_bytes && !interrupted) {
        ssize_t n = read(data_fd, discard.data(), std::min<u64>(skip_bytes, discard.size()));
        if (n < 0 && errno == EINTR) continue;
        if (n < 0) return fail(error("cannot skip in", input));
        if (!n) break;
        skip_bytes -= (u64)n;
      }
    }
  }
  if (interrupted) return 128 + interrupted;
  if (S_ISREG(target.st_mode) && !notrunc && ftruncate(dst.value, 0)) return fail(error("cannot truncate", output));
  if (seek_bytes && lseek(dst.value, (off_t)seek_bytes, SEEK_CUR) < 0) return fail(error("cannot seek in", output));
  if (display.tty && display.mode != Display::Json && !display.silent) fprintf(stderr, "Writing %s -> %s\n", input.c_str(), output.c_str());
  display.start = display.last = display.printed = std::chrono::steady_clock::now();
  std::vector<char> buffer((size_t)block);
  u64 blocks = 0;
  std::string failure;
  while (!interrupted && (!has_count || blocks < count) && (!source_disk || display.done < display.total)) {
    size_t filled = 0;
    size_t wanted = source_disk ? std::min<u64>(buffer.size(), display.total - display.done) : buffer.size();
    while (filled < wanted && !interrupted) {
      ssize_t n = read(data_fd, buffer.data() + filled, wanted - filled);
      if (n < 0 && errno == EINTR) continue;
      if (n < 0) { failure = error("read failed on", input); break; }
      if (!n) {
        if (source_disk) failure = "input disk ended before its detected capacity";
        break;
      }
      filled += (size_t)n;
    }
    if (!failure.empty() || interrupted || !filled) break;
    size_t written = 0;
    while (written < filled && !interrupted) {
      ssize_t n = write(dst.value, buffer.data() + written, filled - written);
      if (n < 0 && errno == EINTR) continue;
      if (n <= 0) { failure = n < 0 ? error("write failed on", output) : "write returned zero"; break; }
      written += (size_t)n;
      display.done += (u64)n;
      display.update();
    }
    if (!failure.empty() || interrupted) break;
    ++blocks;
    if (filled < wanted) break;
  }
  if ((dst.owned || S_ISREG(target.st_mode)) && failure.empty() && !interrupted) {
    display.syncing = true;
    display.update(false, true, true);
  }
  if (dst.owned || S_ISREG(target.st_mode)) {
    int synced;
    do { synced = fsync(dst.value); } while (synced && errno == EINTR);
    if (synced && failure.empty()) failure = error("sync failed on", output);
  }
  bool success = failure.empty() && !interrupted;
  if (success && display.known && display.done < display.total) display.total = display.done;
  display.update(true, success);
  if (!failure.empty()) return fail(failure);
  if (interrupted) {
    fprintf(stderr, "xs dd: interrupted\n");
    return 128 + interrupted;
  }
  return 0;
}
