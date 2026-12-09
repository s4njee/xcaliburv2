#include "install.h"
#include "transport.h"
#include "common.h"
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <signal.h>
#include <unistd.h>
#include <array>
#include <algorithm>
#include <cerrno>
#include <filesystem>
#include <sstream>

namespace {
int remote_command(const std::string& host, const std::string& command, int input, std::string& output) {
  auto args = split_shell_words(remote_shell_command());
  if (args.empty()) die(RERR_SYNTAX, "empty remote shell command");
  args.push_back(host);
  args.push_back(command);
  int pipefd[2];
  if (pipe(pipefd) != 0) die(RERR_IPC, "installer pipe: %s", strerror(errno));
  pid_t child = fork();
  if (child < 0) die(RERR_IPC, "installer fork: %s", strerror(errno));
  if (child == 0) {
    if (input < 0) input = open("/dev/null", O_RDONLY);
    if (input < 0 || dup2(input, STDIN_FILENO) < 0 || dup2(pipefd[1], STDOUT_FILENO) < 0) _exit(RERR_IPC);
    close(pipefd[0]); close(pipefd[1]);
    if (input > 2) close(input);
    umask(g_umask);
    std::vector<char*> argv;
    for (auto& a : args) argv.push_back(a.data());
    argv.push_back(nullptr);
    execvp(argv[0], argv.data());
    fprintf(stderr, "xs: installer cannot execute %s: %s\n", argv[0], strerror(errno));
    _exit(127);
  }
  close(pipefd[1]);
  char buffer[4096];
  bool oversized = false;
  for (;;) {
    ssize_t n = read(pipefd[0], buffer, sizeof buffer);
    if (n < 0 && errno == EINTR) {
      if (g_stop.load()) { kill(child, SIGTERM); break; }
      continue;
    }
    if (n <= 0) break;
    if (output.size() + n > 65536) oversized = true;
    else output.append(buffer, n);
  }
  close(pipefd[0]);
  int status = 0;
  while (waitpid(child, &status, 0) < 0 && errno == EINTR) {
    if (g_stop.load()) kill(child, SIGTERM);
  }
  if (g_stop.load()) return RERR_SIGNAL;
  if (oversized) die(RERR_PROTOCOL, "remote installer output exceeds limit (check shell startup output)");
  return WIFEXITED(status) ? WEXITSTATUS(status) : RERR_SIGNAL;
}

bool version(const std::string& text, std::array<int, 3>& v) {
  return sscanf(text.c_str(), "xs version %d.%d.%d", &v[0], &v[1], &v[2]) == 3 &&
         v[0] >= 0 && v[1] >= 0 && v[2] >= 0;
}

std::filesystem::path release_binary(const std::string& name) {
  std::vector<std::filesystem::path> dirs;
  if (const char* env = getenv("XSYNC_RELEASE_DIR")) dirs.emplace_back(env);
  else {
    auto exe = std::filesystem::path(executable_path()).parent_path();
    dirs = {exe, exe / "../dist", exe / "../share/xs/releases"};
  }
  for (auto& dir : dirs) {
    std::error_code error;
    auto path = dir / name;
    if (std::filesystem::is_regular_file(path, error) && access(path.c_str(), R_OK) == 0) return path;
  }
  die(RERR_FILESELECT, "release artifact %s not found; build the release-static preset or set XSYNC_RELEASE_DIR", name.c_str());
}
int inspect_remote(const std::string& host, bool force, std::string& name, std::string& installed) {
  if (host.empty() || host[0] == '-' || host.find_first_of("\r\n\0", 0, 3) != std::string::npos)
    die(RERR_SYNTAX, "invalid install host");
  std::string output;
  int code = remote_command(host,
      "set -e; uname -s; uname -m; target=\"$HOME/.local/bin/xs\"; "
      "if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs: install target is not a regular file' >&2; exit 4; fi; "
      "if [ -x \"$target\" ]; then \"$target\" --version 2>/dev/null | head -n 1; else printf '\\n'; fi", -1, output);
  if (code) return code;
  std::istringstream lines(output);
  std::string system, arch, extra;
  if (!std::getline(lines, system) || !std::getline(lines, arch) || !std::getline(lines, installed) || std::getline(lines, extra))
    die(RERR_PROTOCOL, "invalid remote platform response (check shell startup output)");
  if (system == "Linux" && (arch == "x86_64" || arch == "amd64")) name = "xs-linux-amd64";
  else if (system == "Linux" && (arch == "aarch64" || arch == "arm64")) name = "xs-linux-arm64";
  else if (system == "Darwin" && (arch == "arm64" || arch == "x86_64")) name = "xs-darwin-universal";
  else die(RERR_UNSUPPORTED, "no release binary for remote platform %s/%s", system.c_str(), arch.c_str());
  std::array<int, 3> current{}, ours{};
  version(std::string("xs version ") + XSYNC_VERSION, ours);
  if (!force && !installed.empty() && (!version(installed, current) || current > ours))
    die(RERR_UNSUPPORTED, "refusing to overwrite remote version '%s'; use --force", installed.c_str());
  return 0;
}
}  // namespace

int deploy_remote(const std::string& host, bool force) {
  for (const char* file : {"CMakeLists.txt", "src/main.cpp", "tools/deploy.py", "tools/release.Dockerfile"}) {
    std::error_code error;
    if (!std::filesystem::is_regular_file(file, error))
      die(RERR_SYNTAX, "--deploy must be run from the xsyncv4 source root (missing %s)", file);
  }
  std::string name, installed;
  int code = inspect_remote(host, force, name, installed);
  if (code) return code;
  std::vector<std::string> args = {"python3", "tools/deploy.py", "--host=" + host,
                                 "--artifact=" + name, "--rsh=" + remote_shell_command()};
  if (force) args.push_back("--force");
  std::vector<char*> argv;
  for (auto& arg : args) argv.push_back(arg.data());
  argv.push_back(nullptr);
  umask(g_umask);
  execvp(argv[0], argv.data());
  die(RERR_CMD_NOTFOUND, "cannot execute python3 for --deploy: %s", strerror(errno));
}

int install_remote(const std::string& host, bool force) {
  std::string name, installed;
  int code = inspect_remote(host, force, name, installed);
  if (code) return code;
  auto binary = release_binary(name);
  int fd = open(binary.c_str(), O_RDONLY | O_CLOEXEC);
  if (fd < 0) die(RERR_FILEIO, "open release %s: %s", binary.c_str(), strerror(errno));
  // The receiving shell performs the version check again before publishing.
  // mktemp and rename keep an interrupted upload from changing the old binary.
  std::string script =
      "set -eu; umask 077; mkdir -p \"$HOME/.local/bin\"; target=\"$HOME/.local/bin/xs\"; "
      "tmp=$(mktemp \"$HOME/.local/bin/.xs-install.XXXXXXXX\"); "
      "trap 'rm -f \"$tmp\"' EXIT; trap 'exit 20' HUP INT TERM; "
      "cat >\"$tmp\"; chmod 755 \"$tmp\"; "
      "new=$(\"$tmp\" --version | head -n 1); "
      "case \"$new\" in 'xs  version " XSYNC_VERSION "  '*) ;; *) echo 'xs: release version mismatch' >&2; exit 4;; esac; ";
  if (!force) script +=
      "current=''; if [ -x \"$target\" ]; then current=$(\"$target\" --version 2>/dev/null | head -n 1); fi; "
      "if [ \"$current\" != " + shell_quote(installed) +
      " ]; then echo 'xs: remote version changed during install; retry or use --force' >&2; exit 4; fi; ";
  script += "if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs: install target is not a regular file' >&2; exit 4; fi; "
            "mv -f \"$tmp\" \"$target\"; printf '%s\\n' \"$new\"";
  std::string output;
  code = remote_command(host, script, fd, output);
  close(fd);
  if (!code) printf("Installed %s on %s at ~/.local/bin/xs\n%s", name.c_str(), host.c_str(), output.c_str());
  return code;
}

namespace app_install {
namespace {
bool hex(std::string_view s, size_t length) {
  return s.size() == length && s.find_first_not_of("0123456789abcdef") == s.npos;
}
bool release_version(std::string_view s) {
  for (int i = 0; i < 3; ++i) {
    auto dot = s.find('.');
    if ((dot == s.npos) != (i == 2)) return false;
    auto part = s.substr(0, dot);
    if (part.empty() || part.size() > 6 || (part.size() > 1 && part[0] == '0') ||
        part.find_first_not_of("0123456789") != part.npos) return false;
    if (i != 2) s.remove_prefix(dot+1);
  }
  return true;
}
void only(const app_json::Value& v, std::initializer_list<std::string_view> keys) {
  if (v.kind != app_json::Value::Object) throw std::runtime_error("installer request must be an object");
  for (const auto& [key, value] : v.object)
    if (std::find(keys.begin(), keys.end(), key) == keys.end())
      throw std::runtime_error("unsupported installer request field");
}
std::string path(const app_json::Value& v) {
  auto p = app_json::unhex(v.at("bytes_hex").string());
  if (p.empty() || p[0] != '/' || p.size() > 4096 || p.find('\0') != p.npos)
    throw std::runtime_error("installer requires an absolute byte path");
  return p;
}
}

Request parse(const app_json::Value& request) {
  Request r;
  r.install = request.at("op").string() == "helper_install";
  if (!r.install) {
    only(request, {"op", "id", "endpoint"});
    return r;
  }
  only(request, {"op", "id", "endpoint", "artifact", "expected", "confirm"});
  if (!request.at("confirm").boolean()) throw std::runtime_error("helper installation requires explicit confirmation");
  const auto& artifact = request.at("artifact");
  only(artifact, {"name","path","version","sha256","bytes"});
  r.artifact_path = path(artifact.at("path"));
  r.artifact = artifact.at("name").string();
  r.version = artifact.at("version").string();
  r.sha256 = artifact.at("sha256").string();
  const auto& count = artifact.at("bytes").string();
  if (count.empty() || count.size() > 9 || count.find_first_not_of("0123456789") != count.npos)
    throw std::runtime_error("invalid artifact size");
  r.size = std::stoull(count);
  if (!r.size || r.size > max_artifact_bytes || !release_version(r.version) || !hex(r.sha256, 64) ||
      (r.artifact != "xs-linux-amd64" && r.artifact != "xs-linux-arm64" && r.artifact != "xs-darwin-universal"))
    throw std::runtime_error("invalid release artifact identity");
  const auto& expected = request.at("expected");
  only(expected, {"sha256","path"});
  r.expected_path = app_json::hex(path(expected.at("path")));
  if (expected.at("sha256").kind != app_json::Value::Null) {
    r.expected_sha256 = expected.at("sha256").string();
    if (!hex(r.expected_sha256, 64)) throw std::runtime_error("invalid installed artifact digest");
  }
  return r;
}

std::string command(const Request& r) {
  // Use the legacy installer's same per-user target, temporary sibling and
  // atomic rename. This fixed bootstrap runs even when xs is missing. The
  // command receives only validated metadata, never code or arbitrary paths.
  return "exec /bin/sh -c " + shell_quote(R"XSAPP(
PATH=/usr/bin:/bin:/usr/sbin:/sbin; LC_ALL=C; export PATH LC_ALL
umask 077
op=$1; wanted=$2; size=$3; version=$4; sha=$5; expect=$6; expect_path=$7
seq=0; tmp=; locked=
cleanup() { if [ -n "$tmp" ]; then rm -f "$tmp"; fi; if [ -n "$locked" ]; then rmdir "$locked" 2>/dev/null; fi; }
trap cleanup EXIT
trap 'exit 20' HUP INT TERM PIPE
frame() {
  seq=$((seq + 1))
  printf '{"schema":"1","id":"remote-operation","seq":"%s",%s}\n' "$seq" "$1"
}
result() {
  frame '"type":"result","status":"'"$1"'","code":"'"$2"'"'
  exit "$2"
}
fail() {
  frame '"type":"error","category":"'"$1"'","operation":"'"$op"'","endpoint":"ssh","retryable":false,"message":"'"$2"'"'
  result failure "$3"
}
digest() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum <"$1"
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 <"$1"
  else return 1; fi | awk 'NR==1 && length($1)==64 && $1 !~ /[^0-9a-f]/ { print $1 }'
}
version_of() {
  "$1" --version 2>/dev/null | awk 'NR==1 && $1=="xs" && $2=="version" && $3 ~ /^[0-9]+\.[0-9]+\.[0-9]+$/ { print $3 }'
}
owned_dir() { [ ! -L "$1" ] && { [ ! -e "$1" ] || { [ -d "$1" ] && [ -O "$1" ]; }; }; }
safe_target() {
  owned_dir "$home/.local" && owned_dir "$bin" && [ ! -L "$target" ] &&
    { [ ! -e "$target" ] || { [ -f "$target" ] && [ -O "$target" ]; }; }
}
current() {
  actual=; installed=
  safe_target || fail selection 'The helper path is not an owned regular file in owned directories' 3
  if [ -e "$target" ]; then
    actual=$(digest "$target")
    [ -n "$actual" ] || fail filesystem 'Cannot hash the current helper' 11
    if [ -x "$target" ]; then installed=$(version_of "$target"); fi
  fi
}
IFS= read -r hello || exit 20
printf '%s\n' '{"schema":"1","id":"remote-hello","seq":"1","type":"capabilities","operations":["helper_inspect","helper_install"],"helper_bootstrap":"1"}'
seq=1
IFS= read -r request || exit 20
platform=
case "$(uname -s)/$(uname -m)" in
  Linux/x86_64|Linux/amd64) platform=xs-linux-amd64;;
  Linux/aarch64|Linux/arm64) platform=xs-linux-arm64;;
  Darwin/arm64|Darwin/x86_64) platform=xs-darwin-universal;;
  *) fail unsupported_feature 'No managed helper exists for this platform' 4;;
esac
case "${HOME:-}" in /*) ;; *) fail selection 'The remote home is unavailable' 3;; esac
home=$(CDPATH= cd -P -- "$HOME" && pwd -P) || fail selection 'The remote home is unavailable' 3
[ -n "$home" ] && [ "$home" != / ] && [ -O "$home" ] || fail selection 'The remote home is not owned by the account' 3
bin=$home/.local/bin; target=$bin/xs
path_hex=$(printf '%s' "$target" | od -An -tx1 | tr -d ' \n')
current
observed_sha=null; observed_version=null; state=missing
if [ -n "$actual" ]; then
  observed_sha='"'"$actual"'"'; state=unrecognized
  if [ -n "$installed" ]; then observed_version='"'"$installed"'"'; state=installed; fi
fi
frame '"type":"helper_observation","endpoint":"ssh","artifact":"'"$platform"'","path":{"bytes_hex":"'"$path_hex"'"},"state":"'"$state"'","sha256":'"$observed_sha"',"version":'"$observed_version"
if [ "$op" = helper_inspect ]; then result success 0; fi
[ "$wanted" = "$platform" ] || fail unsupported_feature 'The artifact is not for the remote platform' 4
[ "$expect_path" = "$path_hex" ] && [ "$actual" = "$expect" ] ||
  fail conflict 'The helper changed after inspection' 3
if [ -n "$actual" ]; then
  [ -n "$installed" ] || fail unsupported_feature 'The existing executable is not a recognized xs helper' 4
  awk -v current="$installed" -v next_version="$version" 'BEGIN {
    split(current,a,"."); split(next_version,b,".");
    for(i=1;i<=3;i++){ if(a[i]+0>b[i]+0)exit 1; if(a[i]+0<b[i]+0)exit 0; }
    exit 0;
  }' || fail unsupported_feature 'Downgrading the managed helper is not supported' 4
fi
mkdir -p "$bin" && safe_target || fail filesystem 'Cannot create the managed helper directory' 11
lock=$bin/.xs-install.lock
mkdir "$lock" 2>/dev/null || fail conflict 'Another install owns the helper lock' 3
locked=$lock
current
[ "$actual" = "$expect" ] || fail conflict 'The helper changed after inspection' 3
tmp=$(mktemp "$bin/.xs-app-install.XXXXXXXX") || fail filesystem 'Cannot stage the helper' 11
frame '"type":"helper_ready"'
head -c "$size" >"$tmp" || fail filesystem 'Cannot write the staged helper' 11
received=$(wc -c <"$tmp" | tr -d '[:space:]')
[ "$received" = "$size" ] && [ "$(digest "$tmp")" = "$sha" ] ||
  fail integrity 'The staged helper does not match the pinned artifact size and SHA-256' 4
chmod 755 "$tmp" || fail filesystem 'Cannot mark the staged helper executable' 11
[ "$(version_of "$tmp")" = "$version" ] ||
  fail incompatible_schema 'The staged helper does not report the expected version' 4
probe=$(printf '%s\n' '{"id":"install-hello","op":"hello","schema":"1"}' '{"id":"install-shutdown","op":"shutdown"}' | "$tmp" --app) ||
  fail incompatible_schema 'The staged helper cannot run the app protocol' 4
case "$probe" in
  *'"id":"install-hello"'*'"schema":"1"'*'"type":"capabilities"'*) ;;
  *'"schema":"1"'*'"id":"install-hello"'*'"type":"capabilities"'*) ;;
  *) fail incompatible_schema 'The staged helper did not negotiate app schema 1' 4;;
esac
frame '"type":"helper_verified","sha256":"'"$sha"'"'
IFS= read -r commit && [ "$commit" = commit ] || exit 20
current
[ "$actual" = "$expect" ] || fail conflict 'The helper changed before publication' 3
mv -f "$tmp" "$target" || fail filesystem 'Cannot atomically publish the helper' 11
tmp=
frame '"type":"helper_installed","endpoint":"ssh","artifact":"'"$platform"'","path":{"bytes_hex":"'"$path_hex"'"},"version":"'"$version"'","sha256":"'"$sha"'"'
result success 0
)XSAPP") + " xs-app-install " + (r.install ? "helper_install" : "helper_inspect") +
      " " + shell_quote(r.artifact) + " " + std::to_string(r.size) + " " + shell_quote(r.version) +
      " " + shell_quote(r.sha256) + " " + shell_quote(r.expected_sha256) + " " + shell_quote(r.expected_path);
}
}  // namespace app_install
