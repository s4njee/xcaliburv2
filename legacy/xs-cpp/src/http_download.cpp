#include "http_download.h"

#include <fcntl.h>
#include <poll.h>
#include <sys/ioctl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <unistd.h>

#include <algorithm>
#include <array>
#include <cerrno>
#include <charconv>
#include <chrono>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <filesystem>
#include <fstream>
#include <limits>
#include <memory>
#include <string>
#include <string_view>
#include <vector>

namespace {
namespace fs = std::filesystem;
using u64 = uint64_t;
constexpr size_t CONNECTIONS = 4;
constexpr u64 MAX_OFFSET = std::numeric_limits<off_t>::max();
volatile sig_atomic_t interrupted = 0;
void stop(int signal) { interrupted = signal; }

std::string lower(std::string_view text) {
  std::string result(text);
  for (char& c : result) if (c >= 'A' && c <= 'Z') c += 'a' - 'A';
  return result;
}
std::string_view trim(std::string_view text) {
  size_t start = text.find_first_not_of(" \t\r\n");
  if (start == std::string_view::npos) return {};
  return text.substr(start, text.find_last_not_of(" \t\r\n") - start + 1);
}
std::optional<u64> number(std::string_view text) {
  u64 value = 0;
  if (text.empty()) return {};
  auto [end, ec] = std::from_chars(text.data(), text.data() + text.size(), value);
  if (ec != std::errc{} || end != text.data() + text.size() || value > MAX_OFFSET) return {};
  return value;
}
bool is_url(std::string_view text) {
  auto prefix = lower(text.substr(0, 8));
  return prefix.starts_with("http://") || prefix.starts_with("https://");
}
int hex(char c) {
  if (c >= '0' && c <= '9') return c - '0';
  if (c >= 'a' && c <= 'f') return c - 'a' + 10;
  if (c >= 'A' && c <= 'F') return c - 'A' + 10;
  return -1;
}
std::string filename(std::string_view url) {
  size_t authority = url.find("://") + 3;
  auto path = url.substr(0, url.find_first_of("?#", authority));
  size_t slash = path.find_last_of('/');
  if (slash == std::string_view::npos || slash < authority || slash + 1 == path.size()) return "index.html";
  auto base = path.substr(slash + 1);
  std::string name;
  for (size_t i = 0; i < base.size() && name.size() < 220; ++i) {
    unsigned char c = base[i];
    if (c == '%' && i + 2 < base.size() && hex(base[i + 1]) >= 0 && hex(base[i + 2]) >= 0) {
      c = static_cast<unsigned char>(hex(base[i + 1]) * 16 + hex(base[i + 2]));
      i += 2;
    }
    name += (c < 32 || c == 127 || c == '/' || c == '\\') ? '_' : static_cast<char>(c);
  }
  return name.empty() || name == "." || name == ".." ? "index.html" : name;
}
std::string human(double size) {
  static constexpr const char* units[]{"B", "KiB", "MiB", "GiB", "TiB"};
  size_t unit = 0;
  while (size >= 1024 && unit < 4) { size /= 1024; ++unit; }
  char text[48];
  snprintf(text, sizeof text, unit ? "%.1f %s" : "%.0f %s", size, units[unit]);
  return text;
}
struct Progress {
  enum Mode { Auto, On, Off, Json } mode = Auto;
  size_t count = 0, index = 0;
  u64 done = 0, prior = 0;
  std::optional<u64> total;
  bool tty = false, painted = false;
  std::string name;
  using Clock = std::chrono::steady_clock;
  Clock::time_point start, last;

  void next(std::string item, size_t position) {
    name = std::move(item);
    index = position;
    done = 0;
    total.reset();
    start = last = Clock::now();
    draw(true);
  }
  void draw(bool force = false, bool complete = false) {
    if (mode == Off) return;
    if (!tty && mode == Auto) return;
    auto now = Clock::now();
    if (!force && now - last < (tty ? std::chrono::milliseconds(100) : std::chrono::milliseconds(500))) return;
    last = now;
    double seconds = std::chrono::duration<double>(now - start).count();
    double rate = seconds > 0 ? done / seconds : 0;
    double fraction = complete ? 1 : total && *total ? std::min(1., static_cast<double>(done) / *total) : 0;
    double overall = (index + fraction) / count;
    if (mode == Json) {
      fprintf(stderr, "{\"type\":\"%s\",\"file\":%zu,\"files\":%zu,\"bytes\":%llu,\"bytes_total\":",
              complete ? "complete" : "progress", index + 1, count, static_cast<unsigned long long>(done));
      if (total) fprintf(stderr, "%llu", static_cast<unsigned long long>(*total));
      else fputs("null", stderr);
      fprintf(stderr, ",\"total_bytes\":%llu,\"bytes_per_second\":%.0f}\n",
              static_cast<unsigned long long>(prior + done), rate);
      return;
    }
    std::string file_tail = human(done) + (total ? "/" + human(*total) : "") + "  " + human(rate) + "/s";
    std::string total_tail = human(prior + done) + "  " + std::to_string(index + complete) + "/" + std::to_string(count) + " files";
    if (!tty) {
      fprintf(stderr, "%s  %s\nTotal  %s\n", name.c_str(), file_tail.c_str(), total_tail.c_str());
      return;
    }
    winsize ws{};
    int columns = ioctl(STDERR_FILENO, TIOCGWINSZ, &ws) == 0 && ws.ws_col ? ws.ws_col : 80;
    int width = std::clamp(columns - 52, 0, 28);
    auto bar = [&](double ratio, bool known) {
      std::string result;
      if (width < 6) return result;
      for (int i = 0; i < width; ++i) result += (known && i < static_cast<int>(ratio * width)) ? "━" : "─";
      return result + (known ? "  " + std::to_string(static_cast<int>(ratio * 100)) + "%  " : "   --%  ");
    };
    auto print = [&](const std::string& label, double ratio, bool known, const std::string& tail) {
      auto graphic = bar(ratio, known);
      int label_space = columns - static_cast<int>(tail.size()) - (graphic.empty() ? 0 : width + 8) - 3;
      if (label_space <= 1) {
        fprintf(stderr, "\r\x1b[2K%.*s", std::max(0, columns - 1), tail.c_str());
      } else {
        fprintf(stderr, "\r\x1b[2K%.*s  %s%s", label_space, label.c_str(), graphic.c_str(), tail.c_str());
      }
    };
    if (painted) fputs("\x1b[1A", stderr);
    print(name, fraction, total.has_value(), file_tail);
    fputc('\n', stderr);
    print("Total", overall, true, total_tail);
    fflush(stderr);
    painted = true;
  }
  void end_line() {
    if (painted) fputc('\n', stderr);
    painted = false;
  }
};

struct Range { u64 first, last, total; };
struct Header {
  int status = 0;
  std::optional<u64> length;
  std::optional<Range> range;
  std::string etag, modified;
};
std::optional<Range> content_range(std::string_view field) {
  if (!field.starts_with("bytes ")) return {};
  field.remove_prefix(6);
  size_t dash = field.find('-'), slash = field.find('/');
  if (dash == std::string_view::npos || slash == std::string_view::npos || slash <= dash) return {};
  auto first = number(field.substr(0, dash)), last = number(field.substr(dash + 1, slash - dash - 1)),
       total = number(field.substr(slash + 1));
  if (!first || !last || !total || *first > *last || *last >= *total) return {};
  return Range{*first, *last, *total};
}
Header headers(const fs::path& file) {
  std::ifstream in(file);
  Header result, block;
  std::string line;
  while (std::getline(in, line)) {
    auto text = trim(line);
    if (text.starts_with("HTTP/")) {
      block = {};
      auto space = text.find(' ');
      if (space != std::string_view::npos)
        if (auto code = number(trim(text.substr(space)).substr(0, 3)); code && *code <= 599)
          block.status = static_cast<int>(*code);
    } else if (text.empty()) {
      if (block.status) result = std::move(block);
      block = {};
    } else if (block.status) {
      auto colon = text.find(':');
      if (colon == std::string_view::npos) continue;
      auto key = lower(text.substr(0, colon));
      auto field = trim(text.substr(colon + 1));
      if (key == "content-length") block.length = number(field);
      else if (key == "content-range") block.range = content_range(field);
      else if (key == "etag") block.etag = field;
      else if (key == "last-modified") block.modified = field;
    }
  }
  return result;
}

struct Download {
  fs::path root, data;
  int file = -1;
  ~Download() {
    if (file >= 0) close(file);
    if (!root.empty()) {
      std::error_code ec;
      fs::remove_all(root, ec);
    }
  }
  bool open_temp() {
    std::string pattern = "./.xs-download.XXXXXX";
    if (!mkdtemp(pattern.data())) return false;
    root = pattern;
    data = root / "body";
    file = open(data.c_str(), O_RDWR | O_CLOEXEC | O_CREAT | O_EXCL, 0666);
    return file >= 0;
  }
  bool publish(std::string& name) {
    if (interrupted || fsync(file) < 0 || interrupted) return false;
    const auto base = name;
    for (u64 n = 0;; ++n) {
      name = n ? base + "." + std::to_string(n) : base;
      // Link the finished file into place without racing an existing name.
      if (link(data.c_str(), name.c_str()) == 0) return true;
      if (errno != EEXIST) return false;
    }
  }
};

struct Request {
  fs::path header, errors;
  u64 offset = 0, got = 0;
  std::optional<u64> limit;
  int fd = -1, code = -1;
  pid_t child = -1;
  Header response;
  bool probe = false;
  ~Request() { close_pipe(); reap(true); }

  void close_pipe() { if (fd >= 0) close(fd); fd = -1; }
  void reap(bool cancel = false) {
    if (child < 0) return;
    int status = 0;
    pid_t result;
    do {
      if (cancel || interrupted) kill(child, SIGTERM);
      result = waitpid(child, &status, 0);
    } while (result < 0 && errno == EINTR);
    if (result > 0 && WIFEXITED(status)) code = WEXITSTATUS(status);
    child = -1;
  }
  bool start(const Download& download, size_t slot, const std::string& url, const std::string& range = {},
             const std::string& validator = {}) {
    header = download.root / ("headers-" + std::to_string(slot));
    errors = download.root / ("errors-" + std::to_string(slot));
    // curl owns TLS, redirect and proxy semantics. Only HTTP(S) is permitted
    // on the original request or on redirects, and no user curlrc is read.
    std::vector<std::string> args{"curl", "--disable", "--location", "--max-redirs", "20", "--globoff",
                                  "--proto", "=http,https", "--proto-redir", "=http,https", "--silent",
                                  "--show-error", "--fail", "--no-buffer", "--connect-timeout", "15",
                                  "--speed-limit", "1", "--speed-time", "30", "--header", "Accept-Encoding: identity",
                                  "--dump-header", header.string(), "--stderr", errors.string(), "--output", "-"};
    if (!range.empty()) { args.emplace_back("--range"); args.push_back(range); }
    if (!validator.empty()) { args.emplace_back("--header"); args.push_back("If-Range: " + validator); }
    args.emplace_back("--"); args.push_back(url);
    std::vector<char*> argv;
    for (auto& arg : args) argv.push_back(arg.data());
    argv.push_back(nullptr);
    int pipes[2];
    if (pipe(pipes) < 0) return false;
    for (int pipefd : pipes) {
      if (fcntl(pipefd, F_SETFD, FD_CLOEXEC) < 0) {
        close(pipes[0]); close(pipes[1]);
        return false;
      }
    }
    child = fork();
    if (child == 0) {
      if (dup2(pipes[1], STDOUT_FILENO) < 0) _exit(126);
      for (int pipefd : pipes) if (pipefd != STDOUT_FILENO) close(pipefd);
      execvp(argv[0], argv.data());
      _exit(127);
    }
    close(pipes[1]);
    if (child < 0) { close(pipes[0]); return false; }
    fd = pipes[0];
    return true;
  }
  std::string diagnostic() const {
    if (code == 127) return "curl is required for HTTP downloads";
    if (response.status >= 400) return "HTTP " + std::to_string(response.status);
    std::ifstream in(errors);
    std::string line;
    if (std::getline(in, line) && !line.empty()) return line;
    return "HTTP download did not finish";
  }
};
using Requests = std::vector<std::unique_ptr<Request>>;

bool write_at(int fd, const char* data, size_t len, u64 off) {
  if (len > MAX_OFFSET - off) { errno = EFBIG; return false; }
  while (len && !interrupted) {
    ssize_t n = pwrite(fd, data, len, static_cast<off_t>(off));
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) {
      if (n == 0) errno = EIO;
      return false;
    }
    off += static_cast<size_t>(n);
    data += n;
    len -= static_cast<size_t>(n);
  }
  return len == 0;
}
enum class Transfer { Ok, RequestError, FileError, Interrupted };
Transfer pump(Download& download, Requests& jobs, Progress& progress, u64 prefix = 0) {
  std::array<char, 128 * 1024> buf;
  while (!interrupted) {
    std::vector<pollfd> pollfds;
    for (auto& job : jobs) pollfds.push_back({job->fd, POLLIN, 0});
    if (std::none_of(pollfds.begin(), pollfds.end(), [](auto p) { return p.fd >= 0; })) break;
    int rc = poll(pollfds.data(), pollfds.size(), 100);
    if (rc < 0 && errno == EINTR) continue;
    if (rc < 0) return Transfer::RequestError;
    for (size_t i = 0; i < jobs.size(); ++i) {
      if (!pollfds[i].revents) continue;
      auto& job = *jobs[i];
      ssize_t n = read(job.fd, buf.data(), buf.size());
      if (n < 0 && errno == EINTR) continue;
      if (n < 0) return Transfer::RequestError;
      if (n == 0) {
        job.close_pipe();
        job.reap();
        job.response = headers(job.header);
        if (job.code) return Transfer::RequestError;
        continue;
      }
      if (jobs.size() == 1 && !prefix && !progress.total) {
        job.response = headers(job.header);
        if (job.probe && job.response.status == 206) {
          if (job.response.range) progress.total = job.response.range->total;
          job.limit = 1;
        } else if (job.response.status == 200 && job.response.length) {
          progress.total = job.response.length;
          job.limit = job.response.length;
        }
      }
      size_t count = static_cast<size_t>(n);
      if (job.limit && count > *job.limit - job.got) return Transfer::RequestError;
      if (job.got > MAX_OFFSET - job.offset || !write_at(download.file, buf.data(), count, job.offset + job.got))
        return interrupted ? Transfer::Interrupted : Transfer::FileError;
      job.got += count;
    }
    progress.done = prefix;
    for (const auto& job : jobs) progress.done += job->got;
    progress.draw();
  }
  return interrupted ? Transfer::Interrupted : Transfer::Ok;
}

bool full_response(const Request& job) {
  return job.response.status >= 200 && job.response.status < 300 && job.response.status != 206 &&
         (!job.response.length || *job.response.length == job.got);
}
bool same_entity(const Header& before, const Header& after) {
  return (before.etag.empty() || after.etag.empty() || before.etag == after.etag) &&
         (before.modified.empty() || after.modified.empty() || before.modified == after.modified);
}

std::string fetch(const std::string& url, Progress& progress, std::string& saved) {
  Download download;
  if (!download.open_temp()) return std::string("cannot create download in current directory: ") + strerror(errno);
  Requests jobs;
  auto& probe = *jobs.emplace_back(std::make_unique<Request>());
  probe.probe = true;
  if (!probe.start(download, 0, url, "0-0")) return "cannot start curl";
  auto result = pump(download, jobs, progress);
  if (result == Transfer::Interrupted) return "interrupted";
  if (result == Transfer::FileError) return std::string("write failed: ") + strerror(errno);

  bool downloaded = result == Transfer::Ok && full_response(probe);
  u64 size = probe.got;
  auto range = probe.response.range;
  bool ranged = result == Transfer::Ok && probe.got == 1 && probe.response.status == 206 &&
                range && range->first == 0 && range->last == 0;
  if (ranged) {
    size = range->total;
    progress.total = size;
    if (size == 1) downloaded = true;
    else {
      const auto initial = probe.response;
      std::string validator = initial.etag.starts_with('"') ? initial.etag : initial.modified;
      // The probe already saved byte zero. Divide the rest across up to four
      // independent curl connections and write each to its own file offset.
      jobs.clear();
      u64 parts = std::min<u64>(CONNECTIONS, size - 1), offset = 1;
      for (u64 i = 0; i < parts; ++i) {
        auto& job = *jobs.emplace_back(std::make_unique<Request>());
        u64 length = (size - 1) / parts + (i < (size - 1) % parts);
        job.offset = offset;
        job.limit = length;
        if (!job.start(download, i + 1, url, std::to_string(offset) + "-" + std::to_string(offset + length - 1),
                       validator)) return "cannot start curl range request";
        offset += length;
      }
      result = pump(download, jobs, progress, 1);
      if (result == Transfer::Interrupted) return "interrupted";
      if (result == Transfer::FileError) return std::string("write failed: ") + strerror(errno);
      downloaded = result == Transfer::Ok && std::all_of(jobs.begin(), jobs.end(), [&](const auto& request) {
        const auto& job = *request;
        const auto& part = job.response.range;
        return job.response.status == 206 && job.got == *job.limit && part && part->total == size &&
               part->first == job.offset && part->last == job.offset + *job.limit - 1 &&
               same_entity(initial, job.response);
      });
    }
  } else if (!downloaded &&
             (probe.code == 127 || (probe.response.status >= 400 &&
               probe.response.status != 400 && probe.response.status != 416))) {
    return probe.diagnostic();
  }

  if (!downloaded) {
    // A failed or ignored subrange invalidates the entire assembled version.
    // Re-fetch it through one GET rather than mixing two representations.
    jobs.clear();
    if (ftruncate(download.file, 0) < 0) return std::string("cannot reset partial download: ") + strerror(errno);
    progress.done = 0;
    progress.total.reset();
    auto& job = *jobs.emplace_back(std::make_unique<Request>());
    if (!job.start(download, CONNECTIONS + 1, url)) return "cannot start curl";
    result = pump(download, jobs, progress);
    if (result == Transfer::Interrupted) return "interrupted";
    if (result == Transfer::FileError) return std::string("write failed: ") + strerror(errno);
    if (result != Transfer::Ok || !full_response(job)) return job.diagnostic();
    size = job.got;
  }

  saved = progress.name;
  if (!download.publish(saved)) return interrupted ? "interrupted" : std::string("cannot save download: ") + strerror(errno);
  progress.total = size;
  progress.done = size;
  progress.draw(true, true);
  return {};
}
} // namespace

std::optional<int> try_http_download(int argc, char** argv) {
  std::vector<std::string> urls;
  Progress progress;
  std::string invalid;
  bool positional = false;
  for (int i = 0; i < argc; ++i) {
    std::string_view arg(argv[i]);
    if (!positional && arg == "--") positional = true;
    else if (!positional && arg == "--progress") progress.mode = Progress::On;
    else if (!positional && arg == "--progress=json") progress.mode = Progress::Json;
    else if (!positional && (arg == "--no-progress" || arg == "-q")) progress.mode = Progress::Off;
    else if (is_url(arg)) urls.emplace_back(arg);
    else if (invalid.empty()) invalid = arg.empty() ? "(empty argument)" : std::string(arg);
  }
  if (urls.empty()) return std::nullopt;
  if (!invalid.empty()) {
    fprintf(stderr, "xs download: expected HTTP(S) URLs and progress options, got %s\n", invalid.c_str());
    return 1;
  }
  struct sigaction action{};
  action.sa_handler = stop;
  sigemptyset(&action.sa_mask);
  sigaction(SIGINT, &action, nullptr);
  sigaction(SIGTERM, &action, nullptr);
  sigaction(SIGHUP, &action, nullptr);
  progress.tty = isatty(STDERR_FILENO) && getenv("TERM") && strcmp(getenv("TERM"), "dumb") != 0;
  progress.count = urls.size();
  int status = 0;
  for (size_t i = 0; i < urls.size() && !interrupted; ++i) {
    progress.next(filename(urls[i]), i);
    std::string saved;
    auto message = fetch(urls[i], progress, saved);
    progress.end_line();
    if (!message.empty()) {
      fprintf(stderr, "xs download: %s: %s\n", progress.name.c_str(), message.c_str());
      status = 1;
    } else {
      if (progress.mode != Progress::Off && progress.mode != Progress::Json)
        fprintf(stderr, "Saved %s (%s)\n", saved.c_str(), human(progress.done).c_str());
      progress.prior += progress.done;
    }
  }
  return interrupted ? 128 + interrupted : status;
}
