#include "fs.h"
#include "app_partials.h"

#include <dirent.h>
#include <fcntl.h>
#include <sys/stat.h>
#include <sys/time.h>
#include <unistd.h>

#include <algorithm>
#include <cerrno>
#include <climits>
#include <map>
#include <shared_mutex>
#include <unordered_map>

#include "progress.h"
#include "output.h"
#include "hardlink.h"
#include "rate_limit.h"
#include "engine.h"
#include "sparse.h"
#include "link_dest.h"
#include "linux_scan.h"

#ifdef __linux__
#include <linux/fs.h>
#include <linux/magic.h>
#include <sys/vfs.h>
#include <sys/ioctl.h>
#endif

#ifdef __APPLE__
#include <sys/attr.h>
#include <sys/vnode.h>
#include <sys/clonefile.h>
#endif

#define XXH_INLINE_ALL
#include <xxhash.h>

#ifndef O_CLOEXEC
#define O_CLOEXEC 0
#endif

std::string errstr(int e) { return std::string(strerror(e)) + " (" + std::to_string(e) + ")"; }

static std::atomic<bool> disk_full{false};
namespace {
thread_local std::string_view listing_path;
thread_local bool listing_destination = false;
struct ListingObservation {
  std::string_view previous_path = listing_path;
  bool previous_destination = listing_destination;
  ListingObservation(std::string_view path, bool destination) { listing_path = path; listing_destination = destination; }
  ~ListingObservation() { listing_path = previous_path; listing_destination = previous_destination; }
};
}
void listing_entry_error(int error, std::string_view name, std::string_view operation, const Entry* entry) {
  if (!g_fs_error_sink) return;
  int saved_errno = errno;
  std::string path = name.empty() ? std::string(listing_path) : path_join(listing_path, name);
  std::string op = std::string(operation) + (listing_destination ? "_destination" : "_source");
  ItemPtr failed;
  if (g_item_sink && !listing_destination && !name.empty()) {
    auto parent = current_item();
    failed = transfer_item(rel_join(parent ? parent->relative : "", name), path, {}, entry ? *entry : Entry{});
  }
  ItemScope scope(failed ? failed : current_item());
  g_fs_error_sink(error, path, op);
  err_line(RERR_PARTIAL, "%s failed on \"%s\": %s", op.c_str(), path.c_str(), errstr(error).c_str());
  item_finish(failed, "failure", "source_error");
  errno = saved_errno;
}
void source_error(int error, std::string_view path, std::string_view operation) {
  int saved_errno = errno;
  if (g_fs_error_sink) g_fs_error_sink(error, path, operation);
  errno = saved_errno;
}
// App progress observes actual metadata work, including deferred directories.
// Keep this off the ordinary CLI's hot path.
struct MetadataActivity {
  bool active = g_fs_error_sink != nullptr;
  MetadataActivity() { if (active) { item_stage(current_item(), "applying_metadata"); g_stats.metadata_active.fetch_add(1); progress_tick(); } }
  ~MetadataActivity() { if (active) { g_stats.metadata_active.fetch_sub(1); progress_tick(); } }
};
void file_io_error(int error, const char* path, const char* operation) {
  if (g_fs_error_sink) g_fs_error_sink(error, path, operation);
  if (disk_full.load()) return;
  if (error == ENOSPC || error == EDQUOT) {
    if (!disk_full.exchange(true)) die(RERR_FILEIO, "%s failed on \"%s\": %s", operation, path, errstr(error).c_str());
    return;
  }
  err_line(RERR_PARTIAL, "%s failed on \"%s\": %s", operation, path, errstr(error).c_str());
}

bool check_attr(int result, const char* path, const char* attribute) {
  if (result == 0) return true;
  int e = errno;
  if (g_fs_error_sink && e != ENOSPC && e != EDQUOT && !disk_full.load())
    g_fs_error_sink(e, path, attribute);
  if (e == ENOSPC || e == EDQUOT || disk_full.load()) { file_io_error(e, path, attribute); return false; }
  err_line(RERR_PARTIAL, "failed to set %s on \"%s\": %s", attribute, path, errstr(e).c_str());
  return false;
}

void Worker::flush_log() {
  if (log.empty()) return;
  if (g_msg_sink) {
    log.pop_back();
    g_msg_sink(0, 0, log);
  } else {
    output_text(log);
  }
  log.clear();
}

bool write_all(int fd, const char* p, size_t n) {
  while (n) {
    ssize_t k = write(fd, p, n);
    if (k < 0) {
      if (errno == EINTR) continue;
      return false;
    }
    p += k;
    n -= (size_t)k;
  }
  return true;
}

// ---------------------------------------------------------------- ids

static std::vector<gid_t> my_groups;
static uid_t my_uid;

void init_ids() {
  my_uid = geteuid();
  g_opt.am_root = my_uid == 0;
  int n = getgroups(0, nullptr);
  if (n > 0) {
    my_groups.resize((size_t)n);
    n = getgroups(n, my_groups.data());
    my_groups.resize(n > 0 ? (size_t)n : 0);
  }
  my_groups.push_back(getegid());
}

bool can_set_gid(u32 gid) {
  if (g_opt.am_root) return true;
  return std::find(my_groups.begin(), my_groups.end(), (gid_t)gid) != my_groups.end();
}
int read_time_flags() {
#ifdef O_NOATIME
  return g_opt.open_noatime ? O_NOATIME : 0;
#else
  return 0;
#endif
}
bool preserve_atime(const Entry& entry) {
  return g_opt.atimes && entry.type != T_DIR && entry.type != T_LNK;
}
bool preserve_crtime(const Entry& entry) {
  return g_opt.crtimes && !(entry.type == T_DIR && g_opt.omit_dir_times) &&
         !(entry.type == T_LNK && g_opt.omit_link_times);
}
char extra_time_code(const Entry& source, const Entry& dest) {
  bool access = preserve_atime(source) && source.atime != dest.atime;
  // rsync itemizes differing create times even when -O/-J omits their writes.
  bool create = g_opt.crtimes && source.crtime != dest.crtime;
  return access && create ? 'b' : access ? 'u' : create ? 'n' : '.';
}

// ---------------------------------------------------------------- listing

void entry_from_stat(const struct stat& st, Entry& e) {
  switch (st.st_mode & S_IFMT) {
    case S_IFREG: e.type = T_REG; break;
    case S_IFDIR: e.type = T_DIR; break;
    case S_IFLNK: e.type = T_LNK; break;
    case S_IFIFO: e.type = T_FIFO; break;
    case S_IFSOCK: e.type = T_SOCK; break;
    case S_IFCHR: e.type = T_CHR; break;
    case S_IFBLK: e.type = T_BLK; break;
    default: e.type = T_NONE;
  }
  e.mode = st.st_mode & 07777;
  e.uid = st.st_uid;
  e.gid = st.st_gid;
  e.size = (i64)st.st_size;  // Includes directory/link lengths for formatted output.
#ifdef __APPLE__
  e.mtime = st.st_mtimespec.tv_sec;
  e.mtime_ns = (u32)st.st_mtimespec.tv_nsec;
  e.atime = st.st_atimespec.tv_sec, e.crtime = st.st_birthtimespec.tv_sec;
  e.fileflags = st.st_flags;
#else
  e.mtime = st.st_mtim.tv_sec;
  e.mtime_ns = (u32)st.st_mtim.tv_nsec;
  e.atime = st.st_atim.tv_sec;
#endif
  e.rdev = (e.type == T_CHR || e.type == T_BLK) ? (u32)st.st_rdev : 0;
  e.dev = (u32)st.st_dev;
  e.hdev = (u64)st.st_dev, e.ino = (u64)st.st_ino, e.nlink = (u64)st.st_nlink;
#ifdef __APPLE__
  e.ctime = st.st_ctimespec.tv_sec, e.ctime_ns = (u32)st.st_ctimespec.tv_nsec;
#else
  e.ctime = st.st_ctim.tv_sec, e.ctime_ns = (u32)st.st_ctim.tv_nsec;
#endif
}

u32 execution_mode(u32 source, u32 destination) {
  if (!(source & 0111)) return destination & ~0111u;
  if (!(destination & 0111)) return destination | ((destination & 0444) >> 2);
  return destination;
}

bool same_entry_time(const Entry& source, const Entry& destination, bool exact) {
  if (!g_opt.modify_window)
    return source.mtime == destination.mtime && (!exact || source.mtime_ns == destination.mtime_ns);
  i64 difference = source.mtime - destination.mtime;
  return (difference < 0 ? -difference : difference) <= g_opt.modify_window;
}

Entry source_snapshot(const Entry& scanned, const struct stat& st, bool receiver) {
  Entry e;
  entry_from_stat(st, e);
  e.mode = incoming_mode(e.mode, e.type);
  incoming_ownership(e);
  e.name_off = scanned.name_off, e.name_len = scanned.name_len;
  e.link_off = scanned.link_off, e.flags = scanned.flags;
  e.item_flags = scanned.item_flags;
  e.time_flags = scanned.time_flags;
  e.fileflags_differ = scanned.fileflags_differ;
  e.access_acl_differ = scanned.access_acl_differ;
  if (g_opt.atimes) e.atime = scanned.atime;  // checksum/read activity must not replace the listed atime.
  e.basis_mode = scanned.basis_mode;
  e.link_basis = scanned.link_basis;
  // Send fresh source bits; receivers retain their original destination classes.
  if (!g_opt.perms && (receiver || !g_opt.executability)) {
    if (g_opt.executability && ((scanned.flags & EF_INPLACE_SAFE) || scanned.link_basis != 255))
      e.mode = execution_mode(e.mode, scanned.basis_mode);
    else e.mode = receiver ? scanned.mode : incoming_mode(scanned.mode, scanned.type);
  }
  return e;
}

bool source_unchanged(int fd, const std::string& path, const struct stat& before) {
  struct stat after, named;
  if (fstat(fd, &after) != 0 || stat(path.c_str(), &named) != 0) return false;
  auto same = [&](const struct stat& st) {
#ifdef __APPLE__
    bool times = st.st_mtimespec.tv_sec == before.st_mtimespec.tv_sec && st.st_mtimespec.tv_nsec == before.st_mtimespec.tv_nsec &&
                 st.st_ctimespec.tv_sec == before.st_ctimespec.tv_sec && st.st_ctimespec.tv_nsec == before.st_ctimespec.tv_nsec;
#else
    bool times = st.st_mtim.tv_sec == before.st_mtim.tv_sec && st.st_mtim.tv_nsec == before.st_mtim.tv_nsec &&
                 st.st_ctim.tv_sec == before.st_ctim.tv_sec && st.st_ctim.tv_nsec == before.st_ctim.tv_nsec;
#endif
    return times && st.st_size == before.st_size && st.st_dev == before.st_dev && st.st_ino == before.st_ino && S_ISREG(st.st_mode);
  };
  if (same(after) && same(named)) return true;
  errno = ESTALE;
  return false;
}

static void resolve_links(int fd, DirList& out, size_t first, unsigned flags) {
  char buf[PATH_MAX];
  for (size_t i = first; i < out.e.size(); i++) {
    if (out.e[i].type != T_LNK) continue;
    if (flags & LD_FOLLOW) {
      struct stat st;
      u32 off = out.e[i].name_off;
      u16 len = out.e[i].name_len;
      if (fstatat(fd, out.names.c_str() + off, &st, 0) == 0) {
        entry_from_stat(st, out.e[i]);
        out.e[i].name_off = off, out.e[i].name_len = len;
      } else {
        out.e[i].flags |= EF_DANGLING;
      }
    } else if (flags & LD_LINKS) {
      ssize_t n = readlinkat(fd, out.names.c_str() + out.e[i].name_off, buf, sizeof buf - 1);
      if (n < 0) {
        listing_entry_error(errno, out.name_sv(out.e[i]), "readlink", &out.e[i]);
        // An unreadable link target is not an empty target to install. The
        // source owns its failed outcome; pruning prevents receiver discovery.
        if (g_item_sink && !listing_destination) out.e[i].type = T_NONE;
        n = 0; out.incomplete = true;
      }
      out.e[i].link_off = out.add_str({buf, (size_t)n});
    }
  }
}

#ifndef __linux__
static int list_dir_generic(int fd, DirList& out) {
  DIR* dir = fdopendir(fd);
  if (!dir) {
    int e = errno;
    close(fd);
    return e;
  }
  for (;;) {
    errno = 0;
    dirent* de = readdir(dir);
    if (!de) {
      if (errno) { listing_entry_error(errno, {}, "scan"); out.incomplete = true; }
      break;
    }
    const char* nm = de->d_name;
    if (nm[0] == '.' && (!nm[1] || (nm[1] == '.' && !nm[2]))) continue;
    struct stat st;
    if (fstatat(dirfd(dir), nm, &st, AT_SYMLINK_NOFOLLOW) != 0) {
      listing_entry_error(errno, nm, "stat");
      out.incomplete = true;
      continue;
    }
    Entry e;
    entry_from_stat(st, e);
    size_t len = strlen(nm);
    e.name_off = out.add_str({nm, len});
    e.name_len = (u16)len;
    out.e.push_back(e);
  }
  closedir(dir);  // owns the duplicated descriptor passed to fdopendir
  return 0;
}
#endif

static int list_dir_fd(int fd, DirList& out, unsigned flags) {
  if (fd < 0) return errno;
  size_t first = out.e.size();
#ifdef __APPLE__
  struct attrlist al {};
  al.bitmapcount = ATTR_BIT_MAP_COUNT;
  al.commonattr = ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_ERROR | ATTR_CMN_NAME | ATTR_CMN_DEVID | ATTR_CMN_OBJTYPE |
                  ATTR_CMN_MODTIME | ATTR_CMN_OWNERID | ATTR_CMN_GRPID | ATTR_CMN_ACCESSMASK;
  if (g_opt.atimes) al.commonattr |= ATTR_CMN_ACCTIME;
  if (g_opt.crtimes) al.commonattr |= ATTR_CMN_CRTIME;
  al.commonattr |= ATTR_CMN_FLAGS;  // SF_DATALESS also controls clone eligibility.
  al.fileattr = ATTR_FILE_LINKCOUNT | ATTR_FILE_DEVTYPE | ATTR_FILE_DATALENGTH;
  static thread_local std::vector<char> abuf(128 * 1024);
  bool fallback = false;
  for (;;) {
    int n = getattrlistbulk(fd, &al, abuf.data(), abuf.size(), 0);
    if (n < 0) {
      if (errno == EINTR) continue;
      if (first == out.e.size() && (errno == ENOTSUP || errno == EINVAL)) {
        fallback = true;
        break;
      }
      int e = errno;
      close(fd);
      return e;
    }
    if (n == 0) break;
    const char* p = abuf.data();
    for (int i = 0; i < n; i++) {
      u32 len;
      memcpy(&len, p, 4);
      const char* f = p + 4;
      attribute_set_t ret;
      memcpy(&ret, f, sizeof ret);
      f += sizeof ret;
      u32 err = 0;
      if (ret.commonattr & ATTR_CMN_ERROR) memcpy(&err, f, 4), f += 4;
      const char* nm = nullptr;
      size_t nlen = 0;
      if (ret.commonattr & ATTR_CMN_NAME) {
        attrreference_t ar;
        memcpy(&ar, f, sizeof ar);
        nm = f + ar.attr_dataoffset;
        nlen = ar.attr_length ? ar.attr_length - 1 : 0;
        f += sizeof ar;
      }
      Entry e;
      u32 objtype = 0, v32;
      if (ret.commonattr & ATTR_CMN_DEVID) memcpy(&v32, f, 4), e.dev = v32, f += 4;
      if (ret.commonattr & ATTR_CMN_OBJTYPE) memcpy(&objtype, f, 4), f += 4;
      if (ret.commonattr & ATTR_CMN_CRTIME) {
        timespec ts; memcpy(&ts, f, sizeof ts); f += sizeof ts;
        e.crtime = ts.tv_sec;
      }
      if (ret.commonattr & ATTR_CMN_MODTIME) {
        timespec ts;
        memcpy(&ts, f, sizeof ts);
        e.mtime = ts.tv_sec, e.mtime_ns = (u32)ts.tv_nsec;
        f += sizeof ts;
      }
      if (ret.commonattr & ATTR_CMN_ACCTIME) {
        timespec ts; memcpy(&ts, f, sizeof ts); f += sizeof ts;
        e.atime = ts.tv_sec;
      }
      if (ret.commonattr & ATTR_CMN_OWNERID) memcpy(&e.uid, f, 4), f += 4;
      if (ret.commonattr & ATTR_CMN_GRPID) memcpy(&e.gid, f, 4), f += 4;
      if (ret.commonattr & ATTR_CMN_ACCESSMASK) memcpy(&v32, f, 4), e.mode = v32 & 07777, f += 4;
      if (ret.commonattr & ATTR_CMN_FLAGS) memcpy(&e.fileflags, f, 4), f += 4;
      if (ret.fileattr & ATTR_FILE_LINKCOUNT) memcpy(&v32, f, 4), e.nlink = v32, f += 4;
      if (ret.fileattr & ATTR_FILE_DEVTYPE) memcpy(&e.rdev, f, 4), f += 4;
      if (ret.fileattr & ATTR_FILE_DATALENGTH) memcpy(&e.size, f, 8), f += 8;
      p += len;
      if (!nm) {
        out.incomplete = true;
        continue;
      }
      switch (objtype) {
        case VREG: e.type = T_REG; break;
        case VDIR: e.type = T_DIR; break;
        case VLNK: e.type = T_LNK; break;
        case VFIFO: e.type = T_FIFO; break;
        case VSOCK: e.type = T_SOCK; break;
        case VCHR: e.type = T_CHR; break;
        case VBLK: e.type = T_BLK; break;
        default: e.type = T_NONE;
      }
      const u32 want = ATTR_CMN_OBJTYPE | ATTR_CMN_MODTIME | ATTR_CMN_ACCESSMASK |
                       (g_opt.atimes ? ATTR_CMN_ACCTIME : 0) | (g_opt.crtimes ? ATTR_CMN_CRTIME : 0) |
                       ATTR_CMN_FLAGS;
      if (g_item_sink || g_opt.hard_links || err || (ret.commonattr & want) != want ||
          (e.type != T_DIR && !(ret.fileattr & ATTR_FILE_LINKCOUNT)) || (e.type == T_REG && !(ret.fileattr & ATTR_FILE_DATALENGTH))) {
        // Attributes missing for this entry: fall back to a plain lstat.
        struct stat st;
        std::string tmp(nm, nlen);
        if (fstatat(fd, tmp.c_str(), &st, AT_SYMLINK_NOFOLLOW) != 0) {
          listing_entry_error(errno, tmp, "stat");
          out.incomplete = true;
          continue;
        }
        entry_from_stat(st, e);
      }
      if (e.type != T_REG) {
        e.size = 0;
        if (output_enabled() || g_opt.list_only) {
          struct stat st;
          std::string name(nm, nlen);
          if (fstatat(fd, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) e.size = st.st_size;
          else { listing_entry_error(errno, name, "stat"); out.incomplete = true; }
        }
      }
      if (e.type != T_CHR && e.type != T_BLK) e.rdev = 0;
      e.name_off = out.add_str({nm, nlen});
      e.name_len = (u16)nlen;
      out.e.push_back(e);
    }
  }
  if (fallback) {
    int fd2 = dup(fd);
    if (fd2 < 0 || list_dir_generic(fd2, out) != 0) {
      int e = errno;
      close(fd);
      return e ? e : EIO;
    }
  }
#elif defined(__linux__)
  {
    int error = list_dir_linux(fd, out);
    if (error) { close(fd); return error; }
  }
#else
  {
    int fd2 = dup(fd);
    int e = fd2 < 0 ? errno : list_dir_generic(fd2, out);
    if (e) {
      close(fd);
      return e;
    }
  }
#endif
  if (g_item_sink) {
    out.e.erase(std::remove_if(out.e.begin() + first,out.e.end(),[&](const Entry& entry) {
      return app_partials::hidden(fd,out.name_sv(entry));
    }),out.e.end());
  }
  if (flags & (LD_LINKS | LD_FOLLOW)) resolve_links(fd, out, first, flags);
  close(fd);
  out.sort();
  return 0;
}

int list_dir(const char* path, DirList& out, unsigned flags) {
  ListingObservation observation(path, false);
  return list_dir_fd(open(path, O_RDONLY | O_DIRECTORY | O_CLOEXEC), out, flags);
}
int destination_list_dir(const char* path, DirList& out, unsigned flags) {
  ListingObservation observation(path, true);
  return list_dir_fd(destination_open_dir(path), out, flags);
}

static bool hash_fd(int fd, u64 out[2]) {
  if (fd < 0) return false;
  ProgressPhase phase(g_stats.verifying_active);
  static thread_local std::vector<char> hb(256 * 1024);
  XXH3_state_t st;
  XXH3_128bits_reset(&st);
  for (;;) {
    ssize_t n = read(fd, hb.data(), hb.size());
    if (n < 0 && errno == EINTR) continue;
    if (n < 0) {
      close(fd);
      return false;
    }
    if (n == 0) break;
    XXH3_128bits_update(&st, hb.data(), (size_t)n);
  }
  close(fd);
  XXH128_hash_t h = XXH3_128bits_digest(&st);
  out[0] = h.low64, out[1] = h.high64;
  g_stats.verified.fetch_add(1, std::memory_order_relaxed);
  return true;
}

bool hash_file(const char* path, u64 out[2]) {
  return hash_fd(open(path, O_RDONLY | O_CLOEXEC | read_time_flags()), out);
}
bool destination_hash_file(const char* path, u64 out[2]) {
  auto p = destination_path(path);
  if (p.fd < 0) return false;
  int fd = openat(p.fd, p.name.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK | read_time_flags());
  struct stat st;
  if (fd >= 0 && (fstat(fd, &st) != 0 || !S_ISREG(st.st_mode))) {
    close(fd);
    errno = EINVAL;
    return false;
  }
  return hash_fd(fd, out);
}

bool hash_prefix_fd(int fd, i64 size, u64 out[2]) {
  if (size < 0) { errno = EINVAL; return false; }
  std::vector<char> bytes(256 * 1024);
  XXH3_state_t hash;
  XXH3_128bits_reset(&hash);
  for (i64 offset = 0; offset < size;) {
    if (g_stop.load()) { errno = EINTR; return false; }
    ssize_t n = pread(fd, bytes.data(), (size_t)std::min<i64>(bytes.size(), size - offset), offset);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) { if (!n) errno = EIO; return false; }
    XXH3_128bits_update(&hash, bytes.data(), (size_t)n);
    offset += n;
  }
  auto digest = XXH3_128bits_digest(&hash);
  out[0] = digest.low64, out[1] = digest.high64;
  return true;
}

ResumePrefix destination_resume_prefix(const char* path, i64 limit) {
  if (app_partials::active()) return app_partials::prefix(path, limit);
  ResumePrefix prefix;
  auto target = destination_path(path);
  if (target.fd < 0 || limit <= 0) return prefix;
  int fd = openat(target.fd, target.name.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK | read_time_flags());
  struct stat before;
  if (fd >= 0 && fstat(fd, &before) == 0 && S_ISREG(before.st_mode) && before.st_size > 0) {
    prefix.size = std::min<i64>(before.st_size, limit);
    if (!hash_prefix_fd(fd, prefix.size, prefix.sum) || !source_unchanged(fd, path, before)) prefix = {};
  }
  if (fd >= 0) close(fd);
  return prefix;
}
ResumePrefix::Basis::~Basis() { if (fd >= 0) close(fd); }

std::string item_code(const char* code, const Entry& entry) {
  std::string result(code);
  if (g_opt.fileflags && result.size() == 11 && result[0] != '*')
    result.push_back(result[2] == '+' ? '+' : result[2] == ' ' ? ' ' : entry.fileflags_differ ? 'f' : '.');
  return result;
}
void set_fileflags(const char* path, const Entry& entry) {
  if (g_opt.fileflags && !g_opt.dry_run && entry.type != T_LNK)
    check_attr(destination_fileflags(path, entry.fileflags, g_opt.hard_links && entry.nlink > 1 && entry.type != T_DIR), path, "file flags");
}

static bool permission_item_diff(const Entry& source, const Entry& before) {
  u32 mask = 07777;
#ifndef __APPLE__
  // A replaced POSIX access ACL carries the basic mode bits. rsync reports
  // that metadata-only change as 'a'; a separate chmod reports special bits.
  if (g_opt.acls && !g_opt.dry_run && source.access_acl_differ) mask = 07000;
#endif
  return (source.mode ^ before.mode) & mask;
}

// ---------------------------------------------------------------- generator

void src_path_of(const DirWork& w, u32 i, std::string& out) {
  if (!w.src_paths.empty()) out = w.src_paths[i];
  else {
    out.assign(w.src_path);
    out.push_back('/');
    out.append(w.src.name_sv(w.src.e[i]));
  }
}

void reserve_directory_metadata(std::atomic<size_t>& used, size_t bytes) {
  constexpr size_t limit = 256 << 20;
  size_t total = used.load(std::memory_order_relaxed);
  do {
    if (bytes > limit - total) {
      // Other generators can reach the same limit while the fatal reply drains.
      static std::mutex exhausted;
      std::lock_guard<std::mutex> report(exhausted);
      die(RERR_PROTOCOL, "protocol error: directory metadata exceeds its transfer memory limit");
    }
  } while (!used.compare_exchange_weak(total, total + bytes, std::memory_order_relaxed));
}

namespace {

struct DeleteCandidate { std::string path, rel, parent; u8 type; std::shared_ptr<const FilterList> filters; };
struct DeleteScan {
  std::string path, rel;
  std::vector<std::string> names;
  std::shared_ptr<const ReceiverFilterNode> node;
  std::atomic<size_t>* directory_metadata;
};
struct FinalDirectory {
  std::string path, rel, source;
  Entry attrs;
  bool mode_ok, time_ok, modified, reported;
  ItemPtr item;
};
std::mutex final_mu;
std::vector<DeleteCandidate> delete_candidates;
std::vector<DeleteScan> delete_scans;
std::vector<FinalDirectory> final_directories;
u64 deletion_count = 0;
bool deletion_limit_reported = false;

bool same_secs(const Entry& a, const Entry& b) {
  if (g_opt.modify_window == 0) return a.mtime == b.mtime;
  i64 d = a.mtime - b.mtime;
  return (d < 0 ? -d : d) <= g_opt.modify_window;
}
bool same_time_exact(const Entry& a, const Entry& b) {
  if (g_opt.modify_window != 0) return same_secs(a, b);
  return a.mtime == b.mtime && a.mtime_ns == b.mtime_ns;
}

void set_mtime(const char* path, const Entry& s, bool nofollow) {
  timespec ts[2];
  ts[0].tv_sec = 0, ts[0].tv_nsec = UTIME_OMIT;
  ts[1].tv_sec = s.mtime, ts[1].tv_nsec = s.mtime_ns;
  check_attr(destination_times(path, ts), path, "times");
}
void set_extra_times(const char* path, const Entry& s, bool access_needed = true) {
  if (g_opt.dry_run) return;
  if (preserve_crtime(s)) {
    struct stat current;
    bool different = true;
    if (destination_stat(path, &current) == 0) {
      Entry before; entry_from_stat(current, before);
      // rsync excludes a Darwin volume's root directory from creation-time writes.
      different = !(current.st_ino == 2 && S_ISDIR(current.st_mode)) && before.crtime != s.crtime;
    }
    if (different) check_attr(destination_crtime(path, s.crtime), path, "creation time");
  }
  if (preserve_atime(s) && access_needed) {
    timespec times[2] = {{s.atime, 0}, {0, UTIME_OMIT}};
    check_attr(destination_times(path, times), path, "access time");
  }
}

void set_mode(const char* path, u32 mode, bool link) {
  if (!link) check_attr(destination_chmod(path, mode), path, "permissions");
#ifdef __APPLE__
  else check_attr(destination_chmod(path, mode), path, "permissions");  // symlinks carry their own permission bits on macOS
#endif
}

void item(Worker& t, const char* code, std::string_view rel, const Entry& entry,
          std::string_view source = {}, const char* target = nullptr, i64 bytes = 0, i64 size = -1) {
  if (!output_enabled()) return;
  if (!g_opt.am_server || g_output_sink) {
    output_event({item_code(code, entry), std::string(rel), std::string(source), target ? target : "", entry.type, size < 0 ? entry.size : size, bytes});
    return;
  }
  bool is_dir = entry.type == T_DIR;
  std::string l;
  if (g_opt.itemize) l.append(item_code(code, entry)).push_back(' ');
  l.append(rel.empty() ? "." : rel);
  if (is_dir) l.push_back('/');
  if (target) l.append(" -> ").append(target);
  t.logf(l);
}

void item_delete(Worker& t, std::string_view rel, bool is_dir) {
  if (!output_enabled()) return;
  if (!g_opt.am_server || g_output_sink) {
    output_event({"*deleting  ", std::string(rel), {}, {}, (u8)(is_dir ? T_DIR : T_NONE)});
    return;
  }
  std::string l = g_opt.itemize ? "*deleting   " : "deleting ";
  l.append(rel);
  if (is_dir) l.push_back('/');
  t.logf(l);
}

void order_deletions(DirList& list) {
  if (!g_opt.delete_after && !g_opt.prune_empty) return;
  // The non-incremental file list used by delete-after and -m groups a directory's
  // files before its subdirectories. Deletion walks that list backwards.
  std::sort(list.e.begin(), list.e.end(), [&](const Entry& a, const Entry& b) {
    if ((a.type == T_DIR) != (b.type == T_DIR)) return a.type != T_DIR;
    return name_cmp(list.name_sv(a), list.name_sv(b)) < 0;
  });
}

bool remove_tree(const std::string& path, u8 type, const std::string& rel, Worker& t, bool limited = false, bool report = true,
                 std::shared_ptr<const FilterList> context = {}, int child_jobs = 1) {
  if (g_stop.load()) return false;
  ProgressPhase phase(g_stats.deleting_active);
  auto permit = [&] {
    if (!limited || g_opt.max_delete < 0 || deletion_count < (u64)g_opt.max_delete) return true;
    if (!deletion_limit_reported) {
      deletion_limit_reported = true;
      err_line(RERR_DEL_LIMIT, "Deletions stopped due to --max-delete limit (%lld)", (long long)g_opt.max_delete);
    }
    return false;
  };
  if (!permit()) return false;
  if (type == T_DIR) {
    context = directory_filters(context, path, true);
    const FilterList& filters = context ? *context : g_opt.filters;
    DirList l;
    int e = destination_list_dir(path.c_str(), l, 0);
    if (e == EACCES && check_attr(destination_chmod(path.c_str(), 0700), path.c_str(), "permissions")) e = destination_list_dir(path.c_str(), l, 0);
    if (e) {
      if (g_fs_error_sink) g_fs_error_sink(e, path, "scan_destination");
      err_line(RERR_PARTIAL, "delete_file: opendir \"%s\" failed: %s", path.c_str(), errstr(e).c_str());
      return false;
    }
    order_deletions(l);
    std::atomic<bool> ok{true};
    const int children_workers = std::min<size_t>(child_jobs, l.e.size());
    std::atomic<size_t> next_child{0};
    auto children = [&](Worker& worker) {
      for (;;) {
        size_t index = next_child.fetch_add(1, std::memory_order_relaxed);
        if (index >= l.e.size()) break;
        size_t i = l.e.size() - index;
        const Entry& c = l.e[i - 1];
        std::string crel = rel_join(rel, l.name_sv(c));
        // Excluded files are protected from deletion, which keeps their directory alive too.
        std::string absolute;
        if (filters.has_absolute()) absolute = FilterList::absolute_path(path_join(path, l.name_sv(c)));
        if (filters.protected_from_deletion(crel, c.type == T_DIR, g_opt.delete_excluded, true, absolute)) {
          if (ok.exchange(false) && !g_opt.quiet) worker.logf("cannot delete non-empty directory: " + rel);
          continue;
        }
        // Keep a single-child chain on this thread until it branches. Once a
        // directory fans out, its workers own complete subtrees without nesting
        // further thread groups.
        if (!remove_tree(path_join(path, l.name_sv(c)), c.type, crel, worker, limited, true, context,
                         children_workers <= 1 ? child_jobs : 1)) ok.store(false);
      }
    };
    std::atomic<u64> child_deletions{0};
    std::vector<std::thread> threads;
    for (int i = 1; i < children_workers; ++i) threads.emplace_back([&] {
      Worker worker;
      children(worker);
      child_deletions.fetch_add(worker.deleted_entries, std::memory_order_relaxed);
      worker.flush_log();
    });
    children(t);
    for (auto& thread : threads) thread.join();
    t.deleted_entries += child_deletions.load(std::memory_order_relaxed);
    if (!ok.load()) return false;
    if (!permit()) return false;
    if (!g_opt.dry_run && destination_rmdir(path.c_str()) != 0) {
      if (g_fs_error_sink) g_fs_error_sink(errno, path, "rmdir_destination");
      err_line(RERR_PARTIAL, "delete_file: rmdir \"%s\" failed: %s", path.c_str(), errstr(errno).c_str());
      return false;
    }
  } else if (!g_opt.dry_run && destination_unlink(path.c_str()) != 0 && errno != ENOENT) {
    if (g_fs_error_sink) g_fs_error_sink(errno, path, "unlink_destination");
    err_line(RERR_PARTIAL, "delete_file: unlink \"%s\" failed: %s", path.c_str(), errstr(errno).c_str());
    return false;
  }
  if (report) item_delete(t, rel, type == T_DIR);
  g_stats.deleted.fetch_add(1, std::memory_order_relaxed);
  ++t.deleted_entries;
  if (g_progress_on || g_phase_sink) progress_tick();
  // Finite limits retain the serial, rsync-compatible deletion order. Unlimited
  // subtree workers do not share this otherwise unused counter.
  if (limited && g_opt.max_delete >= 0) deletion_count++;
  return true;
}

void delete_subtrees(std::vector<std::string>& dirty) {
  // Candidates are disjoint extras: source scanning never descends into an
  // absent subtree. Each worker removes a whole subtree in postorder, retaining
  // its inherited receiver filters and the anchored NOFOLLOW operations.
  const int count = std::min<size_t>(default_jobs(), delete_candidates.size());
  if (!count) return;
  std::atomic<size_t> next{0};
  std::mutex dirty_mu;
  auto run = [&] {
    Worker worker;
    std::vector<std::string> changed;
    while (!g_stop.load()) {
      size_t index = next.fetch_add(1, std::memory_order_relaxed);
      if (index >= delete_candidates.size()) break;
      const auto& candidate = delete_candidates[index];
      u64 before = worker.deleted_entries;
      remove_tree(candidate.path, candidate.type, candidate.rel, worker, true, true, candidate.filters,
                  std::max(1, default_jobs() / count));
      if (worker.deleted_entries != before) changed.push_back(candidate.parent);
    }
    worker.flush_log();
    std::lock_guard<std::mutex> lock(dirty_mu);
    dirty.insert(dirty.end(), std::make_move_iterator(changed.begin()), std::make_move_iterator(changed.end()));
  };
  std::vector<std::thread> threads;
  for (int i = 1; i < count; ++i) threads.emplace_back(run);
  run();
  for (auto& thread : threads) thread.join();
}

// Remove whatever occupies `path` so that something of a different type can replace it.
bool make_way(const std::string& path, const Entry& d, const std::string& rel, const char* what, Worker& t,
              const std::shared_ptr<const FilterList>& context) {
  if (d.type == T_DIR && !g_opt.force && !g_opt.del) {
    // Without --force/--delete only an empty directory may be replaced.
    if (g_opt.dry_run || destination_rmdir(path.c_str()) == 0) return true;
    if (g_fs_error_sink) g_fs_error_sink(errno, path, "replace_destination_type");
    err_line(RERR_PARTIAL, "could not make way for new %s: %s", what, rel.c_str());
    return false;
  }
  return remove_tree(path, d.type, rel, t, false, false, context);
}

// Bring owner/group/mode/mtime of an existing, up-to-date destination entry in line.
void tweak_attrs(const char* path, const Entry& s, const Entry& d, std::string_view rel, char kind, Worker& t, DirWork& work, u32 index) {
  const Options& o = g_opt;
  bool link = s.type == T_LNK;
  bool time_same = (g_opt.checksum && kind == 'f') ? same_time_exact(s, d) : same_secs(s, d);
  char code[12] = ".f.........";
  code[1] = kind;
  bool changed = false;
  code[8] = extra_time_code(s, d);
  if (code[8] != '.') changed = true;
  if (o.group && d.gid != s.gid && can_set_gid(s.gid)) {
    if (!o.dry_run) check_attr(destination_chown(path, (uid_t)-1, s.gid), path, "ownership");
    code[7] = 'g', changed = true;
  }
  if (o.owner && o.am_root && d.uid != s.uid) {
    if (!o.dry_run) check_attr(destination_chown(path, s.uid, (gid_t)-1), path, "ownership");
    code[6] = 'o', changed = true;
  }
  if ((o.perms || (o.executability && s.type == T_REG)) && (d.mode != s.mode || (changed && (s.mode & 06000)))) {
    if (!o.dry_run) set_mode(path, s.mode, link);
    if (permission_item_diff(s, d)) code[5] = 'p';
    changed = true;
  }
  if (o.acls) {
    if (s.item_flags & IF_ACL) code[9] = 'a', changed = true;
    apply_acls(work.src_xattrs[index].acl(), path, s.type, s.mode);
  }
  if (o.xattrs) {
    const FilterList& filters = work.receiver_filter ? *work.receiver_filter : o.filters;
    if (s.item_flags & IF_XATTR) code[10] = 'x', changed = true;
    if (s.item_flags & IF_XATTR) apply_xattrs(work.src_xattrs[index], path, s.type, filters);
  }
  set_extra_times(path, s, s.atime != d.atime || (o.checksum && s.type == T_REG));
  if (o.times && !(link && o.omit_link_times) && (!time_same || (s.item_flags & IF_XATTR))) {
    if (!o.dry_run) set_mtime(path, s, link);
    if (!same_secs(s, d)) code[4] = 't', changed = true;
  }
  if (s.fileflags_differ) changed = true;
  set_fileflags(path, s);
  if (changed && o.output_attrs) note_item(work, index, code, 0, t);
  else if (!changed && o.output_unchanged) {
    memset(code + 2, ' ', 9);
    note_item(work, index, code, 0, t);
  }
}

}  // namespace

void skip_unsafe_links(DirWork& w, Worker& t) {
  if (!g_opt.safe_links) return;
  for (Entry& e : w.src.e) if (e.type == T_LNK && unsafe_link(w.src.link(e), w.rel)) {
    if (g_opt.verbose && !g_opt.quiet) t.logf("ignoring unsafe symlink \"" + rel_join(w.rel, w.src.name_sv(e)) + "\"");
    // Retain its name in the list so --delete protects an existing receiver entry.
    e.type = T_NONE;
  }
}

void prepare_items(DirWork& w) {
  if (!g_item_sink) return;
  if (w.has_attrs && !w.app_directory) {
    w.app_directory = transfer_item(w.rel, w.attr_source.empty() ? w.src_path : w.attr_source, w.dst_path, w.attrs);
    w.app_directory->applied.store(true); // setup_dest or the parent generator pinned it.
    item_preview_source_valid(w.app_directory);
    item_expect_destination(w.app_directory);
  }
  if (!w.app_items.empty()) return;
  w.app_items.resize(w.src.e.size());
  w.destination_names.resize(w.src.e.size());
  for (u32 i = 0; i < w.src.e.size(); ++i) {
    std::string source;
    if (!w.output_sources.empty()) source = w.output_sources[i];
    else src_path_of(w, i, source);
    w.app_items[i] = transfer_item(rel_join(w.rel, w.src.name_sv(w.src.e[i])), std::move(source),
                                  path_join(w.dst_path, w.dst_name(i)), w.src.e[i]);
    w.app_items[i]->parent = w.app_directory;
    w.app_items[i]->plan_owner = &w;
    w.app_items[i]->plan_index = i;
    item_preview_source_valid(w.app_items[i]);
  }
}

void generate(DirWork& w, Worker& t) {
  prepare_items(w);
  ItemScope directory_item(w.app_directory);
  item_preview_source_valid(w.app_directory);
  if (w.app_directory && w.app_directory->preview_stale.load()) {
    for (size_t i=0;i<w.app_items.size();++i) {
      w.src.e[i].flags &= (u8)~EF_DESCEND;
      item_finish(w.app_items[i],"failure","stale_preview");
    }
    return;
  }
  if ((w.app_directory && !item_destination_valid(w.app_directory, true)) ||
      (!w.app_directory && g_app_destination_check && !g_app_destination_check())) {
    for (auto& item : w.app_items) item_finish(item, "failure", "destination_changed");
    return;
  }
  DestinationDirectory directory(w.dst_path, w.destination_parent);
  const Options& o = g_opt;
  bool load_filters = w.has_attrs || !w.rel.empty();
  if (o.delete_after)
    w.receiver_filter_node = std::make_shared<const ReceiverFilterNode>(ReceiverFilterNode{w.dst_path, w.receiver_filter_node, load_filters});
  else if (load_filters) w.receiver_filter = directory_filters(w.receiver_filter, w.dst_path, true);
  const FilterList& filters = w.receiver_filter ? *w.receiver_filter : o.filters;
  DirList& src = w.src;
  DirList& dl = t.dl;
  dl.clear();
  const size_t n = src.e.size();
  w.need.clear();
  skip_unsafe_links(w, t);
  reject_name_collisions(w);

  if (!w.created) {
    if (!g_app_conflict_plan && (!w.rename_to.empty() || (!o.del && n <= 2))) {
      for (size_t i = 0; i < n; i++) {
        std::string_view nm = w.dst_name((u32)i);
        t.p1.assign(w.dst_path).push_back('/');
        t.p1.append(nm);
        struct stat st;
        if (destination_stat(t.p1.c_str(), &st) != 0) continue;
        Entry d;
        entry_from_stat(st, d);
        d.name_off = dl.add_str(nm);
        d.name_len = (u16)nm.size();
        dl.e.push_back(d);
      }
    } else {
      int e = destination_list_dir(w.dst_path.c_str(), dl, 0);
      if (e && !(e == ENOENT && o.dry_run)) {
        if (g_fs_error_sink) g_fs_error_sink(e, w.dst_path, "scan_destination");
        err_line(RERR_PARTIAL, "opendir \"%s\" failed: %s", w.dst_path.c_str(), errstr(e).c_str());
        for (Entry& s : src.e) s.flags &= (u8)~EF_DESCEND;
        for (auto& item : w.app_items) item_finish(item, "failure", "destination_unreadable");
        return;
      }
      if (dl.incomplete) w.no_delete = true;
    }
  }
  if (g_app_conflict_plan) {
    w.conflict_name_key = destination_name_keyer(w.dst_path);
    for (u32 i = 0; i < src.e.size(); ++i) w.conflict_names[w.conflict_name_key(w.dst_name(i))].push_back(i);
    for (const auto& entry : dl.e) {
      auto name = dl.name_sv(entry);
      w.conflict_existing_names.emplace(w.conflict_name_key(name), name);
    }
  }
  if (o.del && o.delete_after && !w.no_delete && w.rename_to.empty()) {
    if (w.directory_metadata) {
      size_t bytes = sizeof(DeleteScan) * 2 + w.dst_path.size() * 2 + w.rel.size() + n * sizeof(std::string);
      for (size_t i = 0; i < n; ++i)
        if (!(src.e[i].item_flags & IF_PRUNED)) bytes += std::strlen(w.dst_name((u32)i));
      reserve_directory_metadata(*w.directory_metadata, bytes);
    }
    DeleteScan scan{w.dst_path, w.rel, {}, w.receiver_filter_node, w.directory_metadata};
    scan.names.reserve(n);
    for (size_t i = 0; i < n; ++i)
      if (!(src.e[i].item_flags & IF_PRUNED)) scan.names.emplace_back(w.dst_name((u32)i));
    std::sort(scan.names.begin(), scan.names.end(), [](const auto& a, const auto& b) { return name_cmp(a, b) < 0; });
    std::lock_guard<std::mutex> lock(final_mu);
    delete_scans.push_back(std::move(scan));
  }
  // Group that newly created children will get: the directory's on BSD/macOS, ours on Linux
  // unless the directory is setgid. Only looked up when something is about to be created.
  w.dgid = getegid();
  bool dgid_known = !o.group;
  auto need_dgid = [&] {
    if (dgid_known) return;
    dgid_known = true;
    struct stat st;
    if (destination_stat(w.dst_path.c_str(), &st) != 0) return;
#ifdef __APPLE__
    w.dgid = st.st_gid;
#else
    if (st.st_mode & S_ISGID) w.dgid = st.st_gid;
#endif
  };

  u64 seen_files = 0, seen_dirs = 0, seen_links = 0, seen_spec = 0, seen_bytes = 0, plan_bytes = 0;
  std::string rel, path;
  auto set_names = [&](std::string_view nm) {
    path.assign(w.dst_path).push_back('/');
    path.append(nm);
    rel.assign(w.rel);
    if (!rel.empty()) rel.push_back('/');
    rel.append(nm);
  };
  auto extra = [&](const Entry& d) {
    if (!o.del || o.delete_after || w.no_delete || !w.rename_to.empty()) return;
    set_names(dl.name_sv(d));
    std::string absolute;
    if (filters.has_absolute()) absolute = FilterList::absolute_path(path);
    if (filters.protected_from_deletion(rel, d.type == T_DIR, o.delete_excluded, false, absolute)) return;
    if (w.directory_metadata)
      reserve_directory_metadata(*w.directory_metadata, 2 * sizeof(DeleteCandidate) + path.size() + rel.size() + w.dst_path.size());
    std::lock_guard<std::mutex> lock(final_mu);
    delete_candidates.push_back({path, rel, w.dst_path, d.type, w.receiver_filter});
  };

  size_t j = 0;
  const size_t m = dl.e.size();
  // Compare shared-inode xattrs before metadata-only updates through an alias
  // can change a later name in this directory's plan. Keep each comparison
  // source-specific: aliases need not request the same values or filters.
  std::vector<bool> shared_xattrs_checked(o.xattrs ? n : 0, false);
  if (o.xattrs) {
    size_t destination = 0;
    for (size_t i = 0; i < n; ++i) {
      Entry& source = src.e[i];
      auto name = w.dst_name((u32)i);
      while (destination < m && name_cmp(dl.name_sv(dl.e[destination]), name) < 0) ++destination;
      if (destination == m || name_cmp(dl.name_sv(dl.e[destination]), name) != 0) continue;
      const Entry& before = dl.e[destination];
      if (before.nlink <= 1 || before.type == T_DIR || before.type != source.type ||
          (source.item_flags & IF_PRUNED) || !w.src_xattrs[i].complete) continue;
      if (o.ignore_existing) continue;
      if (source.type == T_REG && ((o.max_size > 0 && source.size > o.max_size) ||
          (o.min_size > 0 && source.size < o.min_size) ||
          (o.update && (before.mtime > source.mtime ||
                       (before.mtime == source.mtime && before.mtime_ns > source.mtime_ns))))) continue;
      set_names(name);
      u32 uid = ownership_uid(source.uid), gid = ownership_gid(source.gid);
      bool ownership_changed = (o.owner && o.am_root && before.uid != uid) ||
                               (o.group && before.gid != gid && can_set_gid(gid));
      if (xattrs_differ(w.src_xattrs[i], path, source.type, filters, ownership_changed)) source.item_flags |= IF_XATTR;
      shared_xattrs_checked[i] = true;
    }
  }
  for (size_t i = 0; i < n; i++) {
    Entry& s = src.e[i];
    std::string_view name = w.dst_name((u32)i);
    const Entry* d = nullptr;
    while (j < m) {
      int c = name_cmp(dl.name_sv(dl.e[j]), name);
      if (c < 0) {
        extra(dl.e[j++]);
        continue;
      }
      if (c == 0) d = &dl.e[j++];
      break;
    }
    if (s.item_flags & IF_PRUNED) { if (d) extra(*d); continue; }
    s.mode = incoming_mode(s.mode, s.type);
    incoming_ownership(s);
    set_names(name);
    ItemPtr observed = w.app_items.empty() ? ItemPtr{} : w.app_items[i];
    ItemScope observation(observed);
    ItemFinalizer outcome(observed);
    if (observed) item_stage(observed, "planning");
    if (observed && observed->preview_stale.load()) { s.flags &= (u8)~EF_DESCEND; continue; }
    if (s.type == T_NONE && observed && observed->type != T_NONE) {
      outcome.status = "failure"; outcome.reason = "name_collision";
      if (g_fs_error_sink) g_fs_error_sink(0, path, "name_collision");
      continue;
    }
    Entry planned_destination;
    std::string_view conflict_reason;
retry_destination:
    if (observed && g_app_conflict_plan && s.type != T_NONE) {
      bool exists = d != nullptr;
      if (!g_app_conflict_plan(w, (u32)i, planned_destination, exists, conflict_reason)) continue;
      d = exists ? &planned_destination : nullptr;
      name = w.dst_name((u32)i);
      set_names(name);
    } else if (observed) {
      auto revision=d ? DestinationRevision::from(*d) : DestinationRevision::absent();
      if (g_app_preview_destination_check && !g_app_preview_destination_check(observed,revision)) { s.flags &= (u8)~EF_DESCEND; continue; }
      observed->expected_destination = d ? DestinationRevision::from(*d) : DestinationRevision::absent();
      if ((!d || !o.ignore_existing || (s.type == T_DIR && d->type == T_DIR)) &&
          !item_destination_valid(observed)) continue;
    }
    if (!item_preview_source_valid(observed)) { s.flags &= (u8)~EF_DESCEND; continue; }
    if (metadata_enabled() && !w.src_xattrs[i].complete) continue;

    Entry metadata_before;
    if (d && d->type == s.type && d->type != T_DIR && d->nlink > 1 &&
        (o.perms || o.executability || o.owner || o.group || o.fileflags || o.atimes || o.crtimes)) {
      // A prior metadata-only update may already have changed this inode via
      // another destination name, even when -H was not requested.
      struct stat current;
      metadata_before = *d;
      if (destination_stat(path.c_str(), &current) == 0) {
        Entry fresh;
        entry_from_stat(current, fresh);
        if (fresh.type == d->type) {
          metadata_before.fileflags = fresh.fileflags;
          metadata_before.atime = fresh.atime;
          metadata_before.crtime = fresh.crtime;
          metadata_before.mode = fresh.mode;
          metadata_before.uid = fresh.uid;
          metadata_before.gid = fresh.gid;
        }
      }
      d = &metadata_before;
    }
    if (o.fileflags && s.type != T_LNK && d && d->type == s.type)
      s.fileflags_differ = s.fileflags != d->fileflags;
    auto compare_xattrs = [&] {
      if (!metadata_enabled() || !d || d->type != s.type) return;
      bool ownership_changed = (o.owner && o.am_root && d->uid != s.uid) ||
                               (o.group && d->gid != s.gid && can_set_gid(s.gid));
      if (o.xattrs && !shared_xattrs_checked[i] && xattrs_differ(w.src_xattrs[i], path, s.type, filters, ownership_changed)) s.item_flags |= IF_XATTR;
      if (o.acls && acls_differ(w.src_xattrs[i].acl(), path, s.type, &s.access_acl_differ)) s.item_flags |= IF_ACL;
    };
    auto destination_changed = [&] {
      if (!g_app_conflict_plan || !observed) return 0;
      if ((g_app_destination_check && !g_app_destination_check()) ||
          !item_destination_valid(observed->parent, true)) return -1;
      DestinationRevision current;
      if (!item_observe_destination(observed, current)) return -1;
      return current == observed->expected_destination ? 0 : 1;
    };
    switch (s.type) {
      case T_DIR: {
        int changed = destination_changed();
        if (changed < 0) break;
        if (changed) { conflict_reason = "destination_changed"; goto retry_destination; }
        // App skip decisions protect an existing node of a different type too.
        if (observed && d && d->type != T_DIR && o.ignore_existing) {
          outcome.status = "skipped"; outcome.reason = "existing"; break;
        }
        if (!app_partials::prepare_entry(observed)) break;
        seen_dirs++;
        bool keep = d && d->type == T_DIR;
        auto note_created = [&] {
          const XattrSet empty;
          auto alternate = link_dest_directory(rel, s, metadata_enabled() ? w.src_xattrs[i] : empty, filters);
          if (!alternate) { note_item(w, (u32)i, "cd+++++++++", 0, t); return; }
          DirWork directory;
          directory.rel = rel;
          directory.attrs = s;
          if (!w.output_sources.empty()) directory.attr_source = w.output_sources[i];
          else src_path_of(w, (u32)i, directory.attr_source);
          note_directory(directory, &*alternate, false, t, true);
        };
        compare_xattrs();
        if (keep && output_enabled()) {
          DirWork directory;
          directory.rel = rel;
          directory.attrs = s;
          if (!w.output_sources.empty()) directory.attr_source = w.output_sources[i];
          else src_path_of(w, (u32)i, directory.attr_source);
          note_directory(directory, d, false, t);
        }
        u32 final_mode = o.perms ? s.mode : keep ? d->mode : (s.mode & 0777 & ~g_umask);
        bool time_ok = false;
        if (keep) {
          s.flags |= EF_EXISTS | EF_DESCEND;
          if (d->mode == final_mode) s.flags |= EF_MODE_OK;
          if (same_secs(s, *d)) s.flags |= EF_TIME_OK, time_ok = true;
          // A directory we cannot write into is opened up while we work in it; finish_dir()
          // puts the final mode back.
          if (!o.am_root && (d->mode & 0300) != 0300 && !o.dry_run && check_attr(destination_chmod(path.c_str(), d->mode | 0700), path.c_str(), "permissions")) s.flags &= (u8)~EF_MODE_OK;
          if (o.group && d->gid != s.gid && can_set_gid(s.gid) && !o.dry_run) check_attr(destination_chown(path.c_str(), (uid_t)-1, s.gid), path.c_str(), "ownership");
          if (o.owner && o.am_root && d->uid != s.uid && !o.dry_run) check_attr(destination_chown(path.c_str(), s.uid, (gid_t)-1), path.c_str(), "ownership");
        } else {
          if (!d && o.existing) break;
          if (d && !make_way(path, *d, rel, "directory", t, w.receiver_filter)) break;
          need_dgid();
          if (!d && w.lazy_children && o.recursive && s.rdev != 1 && !app_partials::active()) {
            s.flags |= EF_CREATED | EF_DESCEND | EF_LAZY;
            if ((final_mode | 0700) == final_mode && !(final_mode & 07000)) s.flags |= EF_MODE_OK;
            w.modified = true;
            g_stats.created_dirs.fetch_add(1, std::memory_order_relaxed);
            note_created();
          } else if (!o.dry_run && destination_mkdir(path.c_str(), final_mode | 0700) != 0) {
            if (errno == EEXIST && g_app_conflict_plan) {
              --seen_dirs;
              conflict_reason = "destination_changed";
              goto retry_destination;
            }
            if (errno != EEXIST) {
              file_io_error(errno, path.c_str(), "recv_generator: mkdir");
              break;
            }
            s.flags |= EF_EXISTS | EF_DESCEND;
          } else {
            s.flags |= EF_CREATED | EF_DESCEND;
            if ((final_mode | 0700) == final_mode && !(final_mode & 07000)) s.flags |= EF_MODE_OK;
            w.modified = true;
            g_stats.created_dirs.fetch_add(1, std::memory_order_relaxed);
            note_created();
            if (!o.dry_run) {
              if (o.group && s.gid != w.dgid && can_set_gid(s.gid)) check_attr(destination_chown(path.c_str(), (uid_t)-1, s.gid), path.c_str(), "ownership");
              if (o.owner && o.am_root && s.uid != my_uid) check_attr(destination_chown(path.c_str(), s.uid, (gid_t)-1), path.c_str(), "ownership");
            }
          }
        }
        if (o.acls && !(s.flags & EF_LAZY)) apply_acls(w.src_xattrs[i].acl(), path, T_DIR, final_mode);
        if (o.xattrs && (!keep || (s.item_flags & IF_XATTR)) && !(s.flags & EF_LAZY)) apply_xattrs(w.src_xattrs[i], path, T_DIR, filters);
        // Resource-fork and other metadata writes can change filesystem mtimes.
        if (s.item_flags & IF_XATTR) s.flags &= (u8)~EF_TIME_OK, time_ok = false;
        s.mode = final_mode;
        if ((!o.recursive && !(s.item_flags & IF_SELECTED_CHILD)) || s.rdev == 1) {
          // Not descended into: finish its attributes right away.
          if (!o.dry_run) {
            if (!(s.flags & EF_MODE_OK)) check_attr(destination_chmod(path.c_str(), final_mode), path.c_str(), "permissions");
            set_extra_times(path.c_str(), s);
            if (o.times && !o.omit_dir_times && !time_ok) set_mtime(path.c_str(), s, false);
            set_fileflags(path.c_str(), s);
          }
          s.flags &= (u8)~EF_DESCEND;
        }
        if (observed && (s.flags & (EF_EXISTS | EF_CREATED))) observed->applied.store(true);
        if (observed && (s.flags & (EF_EXISTS | EF_CREATED))) item_expect_destination(observed);
        if (observed && (s.flags & (EF_EXISTS | EF_CREATED))) app_partials::own_entry(observed);
        outcome.deferred = s.flags & EF_DESCEND;
        outcome.reason = keep ? "merged" : "created";
        break;
      }

      case T_REG: {
        seen_files++;
        seen_bytes += (u64)s.size;
        if ((o.max_size > 0 && s.size > o.max_size) || (o.min_size > 0 && s.size < o.min_size)) break;
        if (!o.link_dest.empty() && (!d || d->type == T_REG) &&
            !(o.existing && !d) && !(o.ignore_existing && d) &&
            !(o.update && d && (d->mtime > s.mtime || (d->mtime == s.mtime && d->mtime_ns > s.mtime_ns))) &&
            link_dest_regular(w, (u32)i, t, d)) break;
        bool transfer = false;
        if (!d) {
          if (o.existing) break;
          transfer = true;
        } else if (o.ignore_existing) {
          outcome.status = "skipped"; outcome.reason = "existing";
          break;
        } else if (d->type != T_REG) {
          s.item_flags |= IF_NEW_TYPE;
          if (d->type == T_DIR) {
            if (!app_partials::prepare_entry(observed)) break;
            if (!make_way(path, *d, rel, "regular file", t, w.receiver_filter)) break;
            w.modified = true;
            d = nullptr;
            if (observed) observed->expected_destination = DestinationRevision::absent();
            if (!app_partials::removed_entry(observed)) break;
          } else {
            s.flags |= EF_EXISTS;
          }
          transfer = true;
        } else {
          if (o.update && (d->mtime > s.mtime || (d->mtime == s.mtime && d->mtime_ns > s.mtime_ns))) break;
          compare_xattrs();
          bool same;
          if (o.checksum) {
            same = d->size == s.size;
            if (same) {
              u64 hs[2], hd[2];
              if (!src.sums.empty()) hs[0] = src.sums[2 * i], hs[1] = src.sums[2 * i + 1];
              else {
                src_path_of(w, (u32)i, t.p2);
                if (!hash_file(t.p2.c_str(), hs)) {
                  hs[0] = hs[1] = 0, same = false;
                  g_source_io_error.store(true);
                  err_line(RERR_PARTIAL, "source checksum read failed on \"%s\": %s", t.p2.c_str(), errstr(errno).c_str());
                }
              }
              if (same) same = destination_hash_file(path.c_str(), hd) && hs[0] == hd[0] && hs[1] == hd[1];
            }
          } else if (o.ignore_times) {
            same = false;
          } else if (o.size_only) {
            same = d->size == s.size;
          } else {
            same = d->size == s.size && same_secs(s, *d);
          }
          s.basis_mode = d->mode;
          if (!o.perms) s.mode = o.executability ? execution_mode(s.mode, d->mode) : d->mode;
          if (same) {
            if (!app_partials::prepare_entry(observed)) break;
            hardlink_prepare(w, (u32)i, d);
            hardlink_complete(w, (u32)i, s);
            hardlink_follow(w, (u32)i, false);
            tweak_attrs(path.c_str(), s, *d, rel, 'f', t, w, (u32)i);
            if (observed && item_expect_destination(observed)) app_partials::own_entry(observed);
            break;
          }
          s.flags |= EF_EXISTS | EF_INPLACE_SAFE;
          if (d->size != s.size) s.flags |= EF_DIFF_SIZE;
          if (preserve_atime(s) && d->atime != s.atime) s.time_flags |= 1;
          if (preserve_crtime(s) && d->crtime != s.crtime) s.time_flags |= 2;
          if (!same_secs(s, *d)) s.flags |= EF_DIFF_TIME;
          if ((o.perms || o.executability) && d->mode != s.mode) s.item_flags |= IF_PERMS;
          if (o.owner && o.am_root && d->uid != s.uid) s.item_flags |= IF_OWNER;
          if (o.group && d->gid != s.gid && can_set_gid(s.gid)) s.item_flags |= IF_GROUP;
          transfer = true;
        }
        if (transfer) {
          hardlink_prepare(w, (u32)i, d);
          if (o.dry_run) hardlink_complete(w, (u32)i, s);
          // A new name of an inode that is already here, or on its way, needs
          // no data of its own.
          if (hardlink_follow(w, (u32)i, !d && !observed && !o.prune_empty && !app_partials::active())) {
            w.modified = true;
            outcome.deferred = true;
            break;
          }
          if (!o.perms && !(d && d->type == T_REG)) s.mode = s.mode & 0777 & ~g_umask;
          w.need.push_back((u32)i);
          outcome.deferred = true;
          plan_bytes += (u64)s.size;
        }
        break;
      }

      case T_LNK: {
        seen_links++;
        if (d && o.ignore_existing) { outcome.status = "skipped"; outcome.reason = "existing"; break; }
        const char* target = src.link(s);
        compare_xattrs();
        if (d && d->type == T_LNK) {
          char buf[PATH_MAX];
          ssize_t k = destination_readlink(path.c_str(), buf, sizeof buf - 1);
          if (k >= 0 && (size_t)k == strlen(target) && memcmp(buf, target, (size_t)k) == 0) {
            if (!app_partials::prepare_entry(observed)) break;
            if (!o.perms) s.mode = d->mode;
            hardlink_prepare(w, (u32)i, d);
            hardlink_complete(w, (u32)i, s);
            tweak_attrs(path.c_str(), s, *d, rel, 'L', t, w, (u32)i);
            if (observed && item_expect_destination(observed)) app_partials::own_entry(observed);
            break;
          }
        }
        if (d ? o.ignore_existing : o.existing) break;
        if (!app_partials::prepare_entry(observed)) break;
        std::optional<Entry> alternate;
        if (!d && link_dest_nonregular(w, (u32)i, t, alternate)) break;
        hardlink_prepare(w, (u32)i, d);
        u32 lmode = o.perms ? s.mode : (d && d->type == T_LNK) ? d->mode : (s.mode & 0777 & ~g_umask);
        char link_code[12] = "cL+++++++++";
        const Entry* comparison = d ? d : alternate ? &*alternate : nullptr;
        if (comparison && comparison->type == T_LNK) {
          memcpy(link_code + 2, "c........", 9);
          if (!same_secs(s, *comparison) || !o.times || o.omit_link_times) link_code[4] = o.times && !o.omit_link_times ? 't' : 'T';
          if (o.perms && lmode != comparison->mode) link_code[5] = 'p';
          if (o.owner && o.am_root && comparison->uid != s.uid) link_code[6] = 'o';
          if (o.group && comparison->gid != s.gid && can_set_gid(s.gid)) link_code[7] = 'g';
          if (s.item_flags & IF_XATTR) link_code[10] = 'x';
          link_code[8] = extra_time_code(s, *comparison);
        }
        if (d) {
          int changed = destination_changed();
          if (changed < 0) break;
          if (changed) { --seen_links; conflict_reason = "destination_changed"; goto retry_destination; }
          if (d->type == T_DIR) {
            if (!make_way(path, *d, rel, "symlink", t, w.receiver_filter)) break;
          } else if (!o.dry_run) {
            if (destination_unlink(path.c_str()) != 0 && errno != ENOENT) {
              file_io_error(errno, path.c_str(), "unlink_destination");
              break;
            }
          }
        }
        need_dgid();
        if (!o.dry_run) {
          if (destination_symlink(target, path.c_str()) != 0) {
            if (errno == EEXIST && g_app_conflict_plan) {
              --seen_links;
              conflict_reason = "destination_changed";
              goto retry_destination;
            }
            file_io_error(errno, path.c_str(), "symlink");
            break;
          }
          if (lmode != 0777) set_mode(path.c_str(), lmode, true);
          if (o.group && s.gid != w.dgid && can_set_gid(s.gid)) check_attr(destination_chown(path.c_str(), (uid_t)-1, s.gid), path.c_str(), "ownership");
          if (o.owner && o.am_root && s.uid != my_uid) check_attr(destination_chown(path.c_str(), s.uid, (gid_t)-1), path.c_str(), "ownership");
          if (o.xattrs) apply_xattrs(w.src_xattrs[i], path, T_LNK, filters);
          set_extra_times(path.c_str(), s);
          if (o.times && !o.omit_link_times) set_mtime(path.c_str(), s, true);
        }
        w.modified = true;
        g_stats.created_links.fetch_add(1, std::memory_order_relaxed);
        hardlink_complete(w, (u32)i, s);
        note_item(w, (u32)i, link_code, 0, t);
        if (observed) observed->published.store(true);
        if (observed && item_expect_destination(observed)) app_partials::own_entry(observed);
        break;
      }

      case T_FIFO:
      case T_SOCK:
      case T_CHR:
      case T_BLK: {
        seen_spec++;
        if (d && o.ignore_existing) break;
        bool dev = s.type == T_CHR || s.type == T_BLK;
        compare_xattrs();
        u32 final_mode = o.perms ? s.mode : (s.mode & 0777 & ~g_umask);
        if (d && d->type == s.type && (!dev || d->rdev == s.rdev)) {
          if (!o.perms) s.mode = d->mode;
          hardlink_prepare(w, (u32)i, d);
          hardlink_complete(w, (u32)i, s);
          tweak_attrs(path.c_str(), s, *d, rel, dev ? 'D' : 'S', t, w, (u32)i);
          break;
        }
        if (d ? o.ignore_existing : o.existing) break;
        std::optional<Entry> alternate;
        if (!d && link_dest_nonregular(w, (u32)i, t, alternate)) break;
        hardlink_prepare(w, (u32)i, d);
        if (d) {
          if (d->type == T_DIR) {
            if (!make_way(path, *d, rel, "special file", t, w.receiver_filter)) break;
          } else if (!o.dry_run) {
            destination_unlink(path.c_str());
          }
        }
        need_dgid();
        if (!o.dry_run) {
          int r;
          if (s.type == T_FIFO) r = destination_mkfifo(path.c_str(), final_mode);
          else r = destination_mknod(path.c_str(), (s.type == T_SOCK ? S_IFSOCK : s.type == T_CHR ? S_IFCHR : S_IFBLK) | final_mode, (dev_t)s.rdev);
          if (r != 0) {
            file_io_error(errno, path.c_str(), s.type == T_SOCK ? "create socket" : "mknod");
            break;
          }
          if (o.perms) check_attr(destination_chmod(path.c_str(), final_mode), path.c_str(), "permissions");
          if (o.group && s.gid != w.dgid && can_set_gid(s.gid)) check_attr(destination_chown(path.c_str(), (uid_t)-1, s.gid), path.c_str(), "ownership");
          if (o.owner && o.am_root && s.uid != my_uid) check_attr(destination_chown(path.c_str(), s.uid, (gid_t)-1), path.c_str(), "ownership");
          if (o.acls) apply_acls(w.src_xattrs[i].acl(), path, s.type, final_mode);
          if (o.xattrs) apply_xattrs(w.src_xattrs[i], path, s.type, filters);
          set_extra_times(path.c_str(), s);
          if (o.times) set_mtime(path.c_str(), s, false);
          set_fileflags(path.c_str(), s);
        }
        w.modified = true;
        g_stats.created_specials.fetch_add(1, std::memory_order_relaxed);
        hardlink_complete(w, (u32)i, s);
        char special_code[12] = "cS+++++++++";
        special_code[1] = dev ? 'D' : 'S';
        if (alternate) {
          memcpy(special_code + 2, "c........", 9);
          if ((s.flags & EF_DIFF_TIME) || !o.times) special_code[4] = o.times ? 't' : 'T';
          if (s.item_flags & IF_PERMS) special_code[5] = 'p';
          if (s.item_flags & IF_OWNER) special_code[6] = 'o';
          if (s.item_flags & IF_GROUP) special_code[7] = 'g';
          special_code[8] = extra_time_code(s, *alternate);
          if (s.item_flags & IF_ACL) special_code[9] = 'a';
          if (s.item_flags & IF_XATTR) special_code[10] = 'x';
        }
        note_item(w, (u32)i, special_code, 0, t);
        break;
      }
      default: break;
    }
    if (observed && !outcome.deferred && outcome.status == "success" && !observed->failed.load()) observed->applied.store(true);
  }
  for (; j < m; j++) extra(dl.e[j]);

  g_stats.files_seen.fetch_add(seen_files, std::memory_order_relaxed);
  g_stats.dirs_seen.fetch_add(seen_dirs, std::memory_order_relaxed);
  g_stats.links_seen.fetch_add(seen_links, std::memory_order_relaxed);
  g_stats.specials_seen.fetch_add(seen_spec, std::memory_order_relaxed);
  g_stats.bytes_seen.fetch_add(seen_bytes, std::memory_order_relaxed);
  if (!w.need.empty()) {
    need_dgid();
    g_stats.xfer_files_total.fetch_add(w.need.size(), std::memory_order_relaxed);
    g_stats.xfer_bytes_total.fetch_add(plan_bytes, std::memory_order_relaxed);
  }
  if (std::any_of(src.e.begin(), src.e.end(), [](const Entry& e) {
        return e.type == T_DIR && (e.flags & EF_DESCEND);
      })) w.child_anchor = directory.share();
}

void finish_dir(DirWork& w) {
  const Options& o = g_opt;
  if (!w.has_attrs || o.dry_run) return;
  const auto& source = w.attr_source.empty() ? w.src_path : w.attr_source;
  if (w.directory_metadata)
    reserve_directory_metadata(*w.directory_metadata, 2 * sizeof(FinalDirectory) + w.dst_path.size() + w.rel.size() + source.size());
  std::lock_guard<std::mutex> lock(final_mu);
  final_directories.push_back({w.dst_path, w.rel, source,
                               w.attrs, w.mode_ok, w.time_ok, w.modified.load(), w.directory_reported, w.app_directory});
}

void finalize_tree() {
  Worker worker;
  std::vector<std::string> dirty = hardlink_finalize();
  const bool parallel_delete = !g_opt.dry_run && g_opt.max_delete < 0 && default_jobs() > 1;
  if (g_source_io_error.load() && !g_opt.ignore_errors && g_opt.del) {
    err_line(0, "IO error encountered -- skipping file deletion");
  } else {
    if (g_opt.delete_after) {
      // Load each logical parent once, preserving its rules even if a merge
      // file is itself removed before the deletion walk reaches a child.
      std::unordered_map<const ReceiverFilterNode*, std::shared_ptr<const FilterList>> contexts;
      auto refresh = [&](const std::shared_ptr<const ReceiverFilterNode>& node) {
        std::vector<const ReceiverFilterNode*> chain;
        auto current = node.get();
        while (current && !contexts.count(current)) { chain.push_back(current); current = current->parent.get(); }
        auto context = current ? contexts.at(current) : std::shared_ptr<const FilterList>();
        for (auto i = chain.rbegin(); i != chain.rend(); ++i) {
          if ((*i)->load) context = directory_filters(context, (*i)->path, true);
          contexts.emplace(*i, context);
        }
        return context;
      };
      std::sort(delete_scans.begin(), delete_scans.end(), [](const auto& a, const auto& b) { return name_cmp(a.rel, b.rel) < 0; });
      for (const auto& scan : delete_scans) {
        if (g_stop.load() || deletion_limit_reported) break;
        auto context = refresh(scan.node);
        const FilterList& filters = context ? *context : g_opt.filters;
        DirList listed;
        int error = destination_list_dir(scan.path.c_str(), listed, 0);
        if (error == ENOENT && g_opt.dry_run) continue;
        if (error || listed.incomplete) {
          err_line(RERR_PARTIAL, "delete-after: cannot list \"%s\": %s", scan.path.c_str(), error ? errstr(error).c_str() : "incomplete listing");
          continue;
        }
        order_deletions(listed);
        for (size_t i = listed.e.size(); i > 0; --i) {
          const Entry& entry = listed.e[i - 1];
          auto name = listed.name_sv(entry);
          auto found = std::lower_bound(scan.names.begin(), scan.names.end(), name,
                                       [](const auto& a, auto b) { return name_cmp(a, b) < 0; });
          if (found != scan.names.end() && name_cmp(*found, name) == 0) continue;
          std::string path = path_join(scan.path, name), rel = rel_join(scan.rel, name);
          std::string absolute = filters.has_absolute() ? FilterList::absolute_path(path) : "";
          if (filters.protected_from_deletion(rel, entry.type == T_DIR, g_opt.delete_excluded, false, absolute)) continue;
          if (parallel_delete) {
            // Resolve all parent merge contexts before workers can remove the
            // merge files themselves during delete-after.
            if (scan.directory_metadata)
              reserve_directory_metadata(*scan.directory_metadata, 2 * sizeof(DeleteCandidate) + path.size() + rel.size() + scan.path.size());
            delete_candidates.push_back({path, rel, scan.path, entry.type, context});
            continue;
          }
          u64 before = g_stats.deleted.load();
          remove_tree(path, entry.type, rel, worker, true, true, context);
          if (g_stats.deleted.load() != before) dirty.push_back(scan.path);
          if (g_stop.load() || deletion_limit_reported) break;
        }
      }
    }
    // rsync processes a directory's extras from the end of its sorted file list.
    std::sort(delete_candidates.begin(), delete_candidates.end(), [](const auto& a, const auto& b) {
      if (g_opt.prune_empty) {
        if (a.parent != b.parent) return name_cmp(a.parent, b.parent) < 0;
        if ((a.type == T_DIR) != (b.type == T_DIR)) return a.type == T_DIR;
      }
      return a.path > b.path;
    });
    if (parallel_delete) delete_subtrees(dirty);
    else for (const auto& candidate : delete_candidates) {
      if (g_stop.load()) break;
      u64 before = g_stats.deleted.load();
      remove_tree(candidate.path, candidate.type, candidate.rel, worker, true, true, candidate.filters);
      if (g_stats.deleted.load() != before) dirty.push_back(candidate.parent);
      if (deletion_limit_reported) break;
    }
  }
  worker.flush_log();
  const std::unordered_set<std::string> dirty_paths(dirty.begin(), dirty.end());
  // A run of siblings shares one open parent, so each needs one openat instead
  // of a walk from the destination root.
  struct Parent {
    std::string path;
    int fd = -1;
    ~Parent() { if (fd >= 0) close(fd); }
  };
  auto finish = [&](const FinalDirectory& dir, Worker& log, Parent& parent) {
    ItemScope observation(dir.item);
    ItemFinalizer outcome(dir.item);
    if (!item_preview_source_valid(dir.item)) return;
    if (dir.item) dir.item->applied.store(false);
    if (!item_destination_valid(dir.item, true)) return;
    if (!app_partials::validate_entry(dir.item)) return;
    const bool dirty_dir = dirty_paths.count(dir.path) != 0;
    if (dir.rel.empty() && !dir.reported && g_opt.delete_before && g_opt.output_attrs && g_opt.times &&
        !g_opt.omit_dir_times && dirty_dir)
      item(log, ".d..t......", dir.rel, dir.attrs, dir.source);
    const bool time_needed = g_opt.times && !g_opt.omit_dir_times && (!dir.time_ok || dir.modified || dirty_dir);
    if (dir.mode_ok && !time_needed && !preserve_atime(dir.attrs) &&
        !preserve_crtime(dir.attrs) && !g_opt.fileflags) {
      if (dir.item) dir.item->applied.store(true);
      return;
    }
    MetadataActivity metadata;
    size_t slash = dir.path.rfind('/');
    std::string_view parent_path = slash == std::string::npos ? std::string_view() : std::string_view(dir.path).substr(0, slash);
    std::string name = slash == std::string::npos ? dir.path : dir.path.substr(slash + 1);
    if (name.empty() || name == "." || name == "..") parent_path = {};
    else if (parent.path != parent_path || parent.fd < 0) {
      if (parent.fd >= 0) close(parent.fd);
      DestPath p = destination_path(dir.path);
      parent.path = parent_path;
      parent.fd = p.fd >= 0 && p.name == name ? p.release() : -1;
    }
    int fd = !parent_path.empty() && parent.fd >= 0
      ? openat(parent.fd, name.c_str(), O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
      : destination_open_dir(dir.path.c_str());
    if (fd < 0) {
      check_attr(-1, dir.path.c_str(), "open directory for final attributes");
      return;
    }
    if (!dir.mode_ok) check_attr(fchmod(fd, dir.attrs.mode), dir.path.c_str(), "permissions");
    set_extra_times(dir.path.c_str(), dir.attrs);
    if (time_needed) {
      timespec times[2] = {{0, UTIME_OMIT}, {dir.attrs.mtime, dir.attrs.mtime_ns}};
      check_attr(futimens(fd, times), dir.path.c_str(), "times");
    }
    set_fileflags(dir.path.c_str(), dir.attrs);
    close(fd);
    if (dir.item) dir.item->applied.store(true);
    app_partials::own_entry(dir.item);
  };
  // Deepest first: a parent's final mode can deny access to its children. The
  // directories of one depth are independent, so they run in parallel, with
  // siblings sorted together to share their parent.
  auto depth = [](const FinalDirectory& d) { return std::count(d.path.begin(), d.path.end(), '/'); };
  std::sort(final_directories.begin(), final_directories.end(), [&](const auto& a, const auto& b) {
    auto da = depth(a), db = depth(b);
    return da != db ? da > db : a.path < b.path;
  });
  // App sessions observe each directory's outcome in order, so they stay serial.
  const bool serial = g_item_sink || app_partials::active();
  const size_t jobs = (size_t)std::max(1, default_jobs());
  constexpr size_t CHUNK = 256;  // Directories per claim: whole sibling runs, little contention.
  for (size_t begin = 0; begin < final_directories.size() && !g_stop.load();) {
    size_t end = begin;
    bool root = false;
    while (end < final_directories.size() && depth(final_directories[end]) == depth(final_directories[begin]))
      root |= final_directories[end++].rel.empty();
    // The transfer root is the only directory itemized here; it keeps this thread's log.
    size_t threads = serial || root ? 1 : std::min(jobs, (end - begin + CHUNK - 1) / CHUNK);
    std::atomic<size_t> next{begin};
    auto run = [&](Worker& log) {
      Parent parent;
      for (size_t first; !g_stop.load() && (first = next.fetch_add(CHUNK)) < end;)
        for (size_t i = first; i < std::min(end, first + CHUNK); ++i) finish(final_directories[i], log, parent);
    };
    std::vector<std::thread> helpers;
    for (size_t t = 1; t < threads; ++t) helpers.emplace_back([&] { Worker log; run(log); log.flush_log(); });
    run(worker);
    for (auto& helper : helpers) helper.join();
    begin = end;
  }
  worker.flush_log();
  delete_candidates.clear();
  delete_scans.clear();
  final_directories.clear();
}

// ---------------------------------------------------------------- writing files

struct OutputProgress {
  std::mutex mu;
  i64 prefix = 0;
  std::map<i64, i64> ranges;
};

namespace {
struct OpenOutput {
  int dir_fd;
  int stage_fd;
  std::string name, tmp_name, path;
  bool temp, existed, partial, fd_open;
  std::shared_ptr<OutputProgress> progress;
  bool app_owned;
  DestinationRevision identity;
  int ownership_fd;
  int fd;
};
// Interrupt cleanup must never see an output between its creation and its
// registration, or between its publication and unregistration. Workers share
// this lock across those steps, so the creates, metadata and renames of
// different files run in parallel; cleanup takes it exclusively. App sessions
// keep outputs serialized, as their conflict decisions and private partials expect.
std::shared_mutex output_lifecycle_mu;
thread_local int output_lifecycle_depth = 0;  // Nested entries (out_finish -> out_abort) lock once.
thread_local bool output_lifecycle_exclusive = false;
std::atomic<bool> output_stopping{false};  // Cleanup is waiting: admit no new outputs.
std::shared_mutex output_io_mu;
std::mutex open_outputs_mu;  // Guards the registry and next_output_id.
std::unordered_map<u64, OpenOutput> open_outputs;
u64 next_output_id = 0;
std::atomic<bool> output_shutdown{false};

class OutputLifecycle {
 public:
  OutputLifecycle() {
    if (output_lifecycle_depth) { ++output_lifecycle_depth; return; }
    if (output_stopping.load()) { refused_ = true; return; }
    output_lifecycle_exclusive = g_item_sink || app_partials::active();
    if (output_lifecycle_exclusive) output_lifecycle_mu.lock();
    else output_lifecycle_mu.lock_shared();
    output_lifecycle_depth = 1;
  }
  ~OutputLifecycle() {
    // Cleanup takes over the lock of a worker that failed inside; depth is 0 then.
    if (refused_ || !output_lifecycle_depth || --output_lifecycle_depth) return;
    if (output_lifecycle_exclusive) output_lifecycle_mu.unlock();
    else output_lifecycle_mu.unlock_shared();
  }
  OutputLifecycle(const OutputLifecycle&) = delete;
  OutputLifecycle& operator=(const OutputLifecycle&) = delete;
  explicit operator bool() const { return !refused_; }
 private:
  bool refused_ = false;
};

void forget_output(const OutFile& f) {
  std::lock_guard<std::mutex> lock(open_outputs_mu);
  open_outputs.erase(f.output_id);
}

bool register_output(OutFile& f) {
  large_file_cache_policy(f.fd, f.sparse_size_hint);
  f.progress = g_opt.partial ? std::make_shared<OutputProgress>() : nullptr;
  int error = 0;
  if (f.item && f.temp) {
    f.output_identity = {}; // A retry must never inherit a previous inode observation.
    struct stat st;
    if (fstat(f.fd, &st) != 0) error = errno;
    else {
      f.output_identity = DestinationRevision::from(st);
      f.ownership_fd = fcntl(f.fd, F_DUPFD_CLOEXEC, 0);
      if (f.ownership_fd < 0) error = errno;
    }
  }
  {
    std::lock_guard<std::mutex> lock(open_outputs_mu);
    f.output_id = ++next_output_id;
    open_outputs[f.output_id] = {f.dir_fd, f.stage_fd, f.name, f.tmp_name, f.path, f.temp, f.existed, g_opt.partial, true,
                                 f.progress, bool(f.item && f.temp), f.output_identity, f.ownership_fd, f.fd};
  }
  if (!error) return true;
  file_io_error(error, f.path.c_str(), "retain output identity");
  out_abort(f);
  return false;
}

bool output_owned(int parent, const std::string& name, const DestinationRevision& expected,
                  DestinationRevision* observed = nullptr) {
  struct stat st;
  DestinationRevision actual;
  if (fstatat(parent, name.c_str(), &st, AT_SYMLINK_NOFOLLOW) == 0) actual = DestinationRevision::from(st);
  else if (errno == ENOENT) actual = DestinationRevision::absent();
  if (observed) *observed = actual;
  return expected.known && expected.exists && expected.same_object(actual);
}

bool validate_output_ownership(const OutFile& f) {
  if (!f.item || !f.temp) return true;
  DestinationRevision observed;
  if (output_owned(f.stage_fd >= 0 ? f.stage_fd : f.dir_fd, f.tmp_name, f.output_identity, &observed)) return true;
  ItemScope scope(f.item);
  f.item->failed.store(true); f.item->temporary_changed.store(true);
  f.item->expected_conflict = f.output_identity; f.item->observed_conflict = observed;
  if (g_fs_error_sink) g_fs_error_sink(0, f.tmp, "temporary_output_changed");
  err_line(RERR_PARTIAL, "temporary output was replaced or removed: \"%s\"", f.tmp.c_str());
  return false;
}

bool trim_partial(int fd, const OpenOutput& file) {
  if (!file.partial || (!file.temp && file.existed) || !file.fd_open) return true;
  std::lock_guard<std::mutex> lock(file.progress->mu);
  return ftruncate(fd, file.progress->prefix) == 0;
}
}

void cleanup_open_outputs() {
  // New outputs stay out so the workers holding the shared lock drain.
  output_stopping.store(true);
  std::unique_lock<std::shared_mutex> lifecycle(output_lifecycle_mu, std::defer_lock);
  // A worker that fails fatally inside out_open/out_finish arrives here holding
  // the lifecycle lock, and exits without returning to release it.
  if (!(output_lifecycle_depth && output_lifecycle_exclusive)) {
    if (output_lifecycle_depth) output_lifecycle_mu.unlock_shared();
    lifecycle.lock();
  }
  output_lifecycle_depth = 0;
  std::lock_guard<std::mutex> registry(open_outputs_mu);
  output_shutdown.store(true);
  // Wait for writes to finish before trimming, closing and publishing a prefix.
  // Writes hold only the shared I/O lock and their own progress mutex.
  std::unique_lock<std::shared_mutex> io_lock(output_io_mu);
  auto private_error = [](int error,const OpenOutput& file,const char* operation) {
    if (g_fs_error_sink) g_fs_error_sink(error,file.path,operation);
    // Cleanup already owns the exclusive I/O lock. Record the failure without
    // entering die(), which would recursively attempt cleanup under this lock.
    err_line(RERR_PARTIAL,"%s failed on \"%s\": %s",operation,file.path.c_str(),errstr(error).c_str());
  };
  for (const auto& [id, f] : open_outputs) {
    int fd = f.fd;
    bool keep = f.partial && trim_partial(fd, f);
    if (!keep && f.partial && f.stage_fd >= 0) private_error(errno,f,"trim private partial");
    if (f.fd_open && close(fd)) {
      if (f.stage_fd >= 0) {
        private_error(errno,f,"close private partial");
        keep = false;
      }
    }
    if (f.stage_fd >= 0) {
      if (keep) app_partials::retained(f.stage_fd,f.tmp_name,f.identity);
      else app_partials::discarded(f.stage_fd,f.tmp_name,f.identity);
      close(f.stage_fd);
    } else if (f.temp) {
      if ((!f.app_owned || output_owned(f.dir_fd, f.tmp_name, f.identity)) &&
          (!keep || renameat(f.dir_fd, f.tmp_name.c_str(), f.dir_fd, f.name.c_str()) != 0))
        unlinkat(f.dir_fd, f.tmp_name.c_str(), 0);
    } else if (!f.existed && !keep) unlinkat(f.dir_fd, f.name.c_str(), 0);
    if (f.ownership_fd >= 0) close(f.ownership_fd);
    close(f.dir_fd);
  }
  open_outputs.clear();
  app_partials::stopped();
}

// Called while the shared output I/O lock protects the descriptor from cleanup.
static void record_output_range(OutFile& f, size_t size, i64 offset) {
  item_progress(f.item, size);
  if (g_opt.partial && size) {
    auto& progress = *f.progress;
    std::lock_guard<std::mutex> lock(progress.mu);
    i64 end = offset + (i64)size;
    auto next = progress.ranges.lower_bound(offset);
    if (next != progress.ranges.begin()) {
      auto previous = std::prev(next);
      if (previous->second >= offset) offset = previous->first, end = std::max(end, previous->second), next = progress.ranges.erase(previous);
    }
    while (next != progress.ranges.end() && next->first <= end) {
      end = std::max(end, next->second);
      next = progress.ranges.erase(next);
    }
    if (offset <= progress.prefix) progress.prefix = std::max(progress.prefix, end);
    else progress.ranges.emplace(offset, end);
    while (!progress.ranges.empty() && progress.ranges.begin()->first <= progress.prefix) {
      progress.prefix = std::max(progress.prefix, progress.ranges.begin()->second);
      progress.ranges.erase(progress.ranges.begin());
    }
  }
}

void large_file_cache_policy(int fd, i64 size) {
#ifdef __APPLE__
  if (size >= (1LL << 30)) (void)fcntl(fd, F_NOCACHE, 1);
#else
  (void)fd; (void)size;
#endif
}

int out_clone_data(OutFile& f, int source, i64 size) {
#ifdef __linux__
  std::shared_lock<std::shared_mutex> io_lock(output_io_mu);
  if (output_shutdown) { errno = ECANCELED; return -1; }
  if (ioctl(f.fd, FICLONE, source) == 0) {
    record_output_range(f, (size_t)size, 0);
    return 1;
  }
  if (errno == EXDEV || errno == EOPNOTSUPP || errno == ENOTTY || errno == EINVAL || errno == ENOSYS || errno == EPERM) {
    // Only empty private/new outputs are eligible. Discard any partial result
    // before falling back, without touching an existing --inplace inode.
    if (ftruncate(f.fd, 0) != 0) return -1;
    return 0;
  }
  return -1;
#else
  (void)f; (void)source; (void)size;
  return 0;
#endif
}

bool parallel_file_ranges(const DirList& list, const std::vector<u32>& needed) {
  // Cached byte copies often lose throughput when several workers contend on
  // one inode. Keep automatic worker selection at file granularity; explicit
  // -jN permits ranges for workloads that benefit from read/compression overlap.
  if (g_opt.jobs <= 1) return false;
  int large = 0;
  for (u32 index : needed)
    if (list.e[index].type == T_REG && list.e[index].size >= (32 << 20) && ++large > 1) return false;
  // Independent large files already provide file-level parallelism. Splitting
  // them too can add inode contention without exposing more useful work.
  return true;
}

bool native_copy_ranges(int source, int destination) {
#ifdef __linux__
  struct statfs input{}, output{};
  if (fstatfs(source, &input) != 0 || fstatfs(destination, &output) != 0 || input.f_type != output.f_type) return false;
  // Generic kernel splice copies on ext4 can be much slower than buffered
  // reads/writes. Reserve range copies for native reflink implementations.
  return input.f_type == BTRFS_SUPER_MAGIC || input.f_type == XFS_SUPER_MAGIC;
#else
  (void)source; (void)destination;
  return false;
#endif
}

ssize_t out_copy_range(OutFile& f, int source, size_t size, i64 offset) {
#ifdef __linux__
  std::shared_lock<std::shared_mutex> io_lock(output_io_mu);
  if (output_shutdown) { errno = ECANCELED; return -1; }
  off_t input_offset = offset, output_offset = offset;
  ssize_t count = copy_file_range(source, &input_offset, f.fd, &output_offset, size, 0);
  if (count > 0) record_output_range(f, (size_t)count, offset);
  return count;
#else
  (void)f; (void)source; (void)size; (void)offset;
  errno = ENOTSUP;
  return -1;
#endif
}

bool out_write(OutFile& f, const char* bytes, size_t size, i64 offset) {
  std::shared_lock<std::shared_mutex> io_lock(output_io_mu);
  if (output_shutdown) { errno = ECANCELED; return false; }
  if (g_opt.sparse && (offset < 0 || size > (u64)INT64_MAX - (u64)offset)) { errno = EINVAL; return false; }
  size_t done = 0;
  while (done < size) {
    size_t count = size - done;
    if (g_opt.bwlimit && !g_opt.am_server && !g_opt.pushing && !g_opt.receiving) {
      count = g_local_limiter.acquire(count);
      if (!count) { errno = ECANCELED; return false; }
    }
    if (g_opt.sparse) {
      if (!f.sparse_prepared) {
        struct stat st;
        if (fstat(f.fd, &st) != 0) return false;
        if (st.st_size < f.sparse_size_hint && ftruncate(f.fd, f.sparse_size_hint) != 0) return false;
        f.sparse_size_hint = std::max<i64>(st.st_size, f.sparse_size_hint);
        f.sparse_prepared = true;
      }
      if (!sparse_write(f.fd, bytes + done, count, offset + (i64)done, !f.temp && f.existed)) return false;
      done += count;
      continue;
    }
    ssize_t n = pwrite(f.fd, bytes + done, count, offset + (i64)done);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) { if (!n) errno = EIO; return false; }
    done += (size_t)n;
  }
  record_output_range(f, size, offset);
  return true;
}

bool out_restore_prefix(OutFile& f, const ResumePrefix& prefix) {
  int fd = prefix.basis ? (prefix.basis->fd >= 0 ? fcntl(prefix.basis->fd,F_DUPFD_CLOEXEC,0) :
    app_partials::open_prefix(prefix.basis->path,prefix.basis->published,prefix.basis->identity)) :
    openat(f.dir_fd, f.name.c_str(), O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK | read_time_flags());
  struct stat before;
  if (fd < 0) return false;
  if (fstat(fd, &before) != 0 || !S_ISREG(before.st_mode) || before.st_size < prefix.size) {
    close(fd);
    errno = ESTALE;
    return false;
  }
  std::vector<char> bytes(256 * 1024);
  XXH3_state_t hash;
  XXH3_128bits_reset(&hash);
  bool ok = true;
  struct stat output;
  bool inplace = fstat(f.fd, &output) == 0 && output.st_dev == before.st_dev && output.st_ino == before.st_ino;
  for (i64 offset = 0; offset < prefix.size;) {
    if (g_stop.load()) { errno = EINTR; ok = false; break; }
    ssize_t n = pread(fd, bytes.data(), (size_t)std::min<i64>(bytes.size(), prefix.size - offset), offset);
    if (n < 0 && errno == EINTR) continue;
    if (n <= 0) { if (!n) errno = ESTALE; ok = false; break; }
    XXH3_128bits_update(&hash, bytes.data(), (size_t)n);
    if (!inplace && !out_write(f, bytes.data(), (size_t)n, offset)) { ok = false; break; }
    offset += n;
  }
  auto digest = XXH3_128bits_digest(&hash);
  struct stat after;
  bool stable = prefix.basis ? fstat(fd,&after) == 0 && DestinationRevision::from(before) == DestinationRevision::from(after) &&
    prefix.basis->identity == DestinationRevision::from(before) : source_unchanged(fd, f.path, before);
  if (ok && (digest.low64 != prefix.sum[0] || digest.high64 != prefix.sum[1] || !stable)) {
    errno = ESTALE;
    ok = false;
  }
  int error = errno;
  close(fd);
  if (ok && inplace && prefix.basis) record_output_range(f,size_t(prefix.size),0);
  errno = error;
  return ok;
}

static u64 next_rand(Worker& t) {
  if (!t.rng) t.rng = now_ns() ^ ((u64)getpid() << 32) ^ (u64)(uintptr_t)&t;
  t.rng ^= t.rng << 13, t.rng ^= t.rng >> 7, t.rng ^= t.rng << 17;
  return t.rng;
}

bool out_open(OutFile& f, DirWork& w, u32 idx, Worker& t, bool force_temp, bool readable) {
  OutputLifecycle lifecycle;
  if (!lifecycle || output_shutdown || g_stop.load()) return false;
  const Options& o = g_opt;
  const Entry& s = w.src.e[idx];
  f.item = w.app_items.empty() ? ItemPtr{} : w.app_items[idx];
  if (!item_destination_valid(f.item)) return false;
  std::string_view name = w.dst_name(idx);
  f.path = path_join(w.dst_path, name);
  f.fd = f.dir_fd = f.stage_fd = -1;
  f.output_id = 0;
  f.temp = false;
  f.cloned_flags = false, f.clone_fileflags = 0;
  f.size = -1;
  f.sparse_size_hint = s.size;
  f.sparse_prepared = false;
  // Sparse finalization joins zeroes split across unaligned delta blocks.
  const bool read_required = readable;
  readable |= o.sparse;
  f.existed = s.flags & EF_EXISTS;
  f.basis_identity = false;
  auto p = destination_path(f.path);
  if (p.fd < 0) {
    file_io_error(errno, f.path.c_str(), "open destination parent");
    return false;
  }
  f.name = p.name;
  f.dir_fd = p.release();
  if (f.existed && !(s.item_flags & IF_NEW_TYPE) && o.output_attrs && (o.owner || o.group)) {
    struct stat basis;
    if (fstatat(f.dir_fd, f.name.c_str(), &basis, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(basis.st_mode)) {
      f.basis_identity = true;
      f.basis_uid = basis.st_uid, f.basis_gid = basis.st_gid;
    }
  }
  if (!f.existed && s.link_basis != 255 && o.output_attrs && (o.owner || o.group)) {
    auto parent = link_dest_path(w, idx);
    struct stat basis;
    if (parent.fd >= 0 && fstatat(parent.fd, parent.name.c_str(), &basis, AT_SYMLINK_NOFOLLOW) == 0 && S_ISREG(basis.st_mode)) {
      f.basis_identity = true;
      f.basis_uid = basis.st_uid, f.basis_gid = basis.st_gid;
    }
  }
  auto failed = [&](const char* operation) {
    int error = errno;
    close(f.dir_fd);
    f.dir_fd = -1;
    file_io_error(error, f.path.c_str(), operation);
    return false;
  };
  if (app_partials::active()) {
    if (!f.item) { errno = EINVAL; return failed("private app output without an item"); }
    if (!app_partials::open_stage(f)) { close(f.dir_fd); f.dir_fd = -1; return false; }
    return register_output(f);
  }
  mode_t mode = s.mode & 0777;
  f.created_mode = mode;
  if (f.existed && o.inplace && (s.flags & EF_INPLACE_SAFE)) {
    f.fd = openat(f.dir_fd, f.name.c_str(), (readable ? O_RDWR : O_WRONLY) | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK | (readable ? read_time_flags() : 0));
    if (f.fd < 0 && errno == EACCES && o.sparse && !read_required)
      f.fd = openat(f.dir_fd, f.name.c_str(), O_WRONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (f.fd < 0) return failed("open --inplace");
    struct stat st;
    if (fstat(f.fd, &st) != 0 || !S_ISREG(st.st_mode)) {
      close(f.fd);
      f.fd = -1;
      errno = EINVAL;
      return failed("open --inplace regular file");
    }
    return register_output(f);
  }
  if (!f.existed && (o.direct_new || o.inplace) && !force_temp) {
    f.fd = openat(f.dir_fd, f.name.c_str(), (readable ? O_RDWR : O_WRONLY) | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, mode);
    if (f.fd >= 0) return register_output(f);
    if (errno != EEXIST) return failed("open");
  }
  static const char al[] = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
  for (int tries = 0; tries < 100; tries++) {
    f.tmp_name = "." + std::string(name.substr(0, std::min<size_t>(name.size(), 240))) + ".";
    u64 r = next_rand(t);
    for (int k = 0; k < 6; k++) f.tmp_name.push_back(al[r % 62]), r /= 62;
    f.tmp = path_join(w.dst_path, f.tmp_name);
    f.fd = openat(f.dir_fd, f.tmp_name.c_str(), (readable ? O_RDWR : O_WRONLY) | O_CREAT | O_EXCL | O_CLOEXEC | O_NOFOLLOW, mode | 0600);
    if (f.fd >= 0) {
      f.temp = true;
      f.created_mode = mode | 0600;
      return register_output(f);
    }
    if (errno != EEXIST) break;
  }
  return failed("mkstemp");
}

void out_abort(OutFile& f, bool keep_partial) {
  OutputLifecycle lifecycle;
  if (!lifecycle || output_shutdown) { f.fd = f.dir_fd = f.stage_fd = -1; return; }
  if (keep_partial && f.fd >= 0) {
    OpenOutput entry{};
    bool found = false;
    {
      std::lock_guard<std::mutex> lock(open_outputs_mu);
      auto it = open_outputs.find(f.output_id);
      if ((found = it != open_outputs.end())) entry = it->second;
    }
    if (found && !trim_partial(f.fd, entry)) keep_partial = false;
  }
  forget_output(f);
  if (f.fd >= 0) close(f.fd);
  f.fd = -1;
  if (f.dir_fd < 0) return;
  if (f.stage_fd >= 0) {
    if (keep_partial) app_partials::retained(f.stage_fd,f.tmp_name,f.output_identity);
    else app_partials::discarded(f.stage_fd,f.tmp_name,f.output_identity);
    close(f.stage_fd); f.stage_fd = -1;
  } else if (f.temp) {
    if (keep_partial && renameat(f.dir_fd, f.tmp_name.c_str(), f.dir_fd, f.name.c_str()) != 0) {
      err_line(RERR_PARTIAL, "failed to keep partial \"%s\": %s", f.path.c_str(), errstr(errno).c_str());
      keep_partial = false;
    }
    if (!keep_partial && (!f.item || output_owned(f.dir_fd, f.tmp_name, f.output_identity)))
      unlinkat(f.dir_fd, f.tmp_name.c_str(), 0);
  } else if (!f.existed && !keep_partial) unlinkat(f.dir_fd, f.name.c_str(), 0);
  if (f.ownership_fd >= 0) close(f.ownership_fd);
  f.ownership_fd = -1;
  close(f.dir_fd);
  f.dir_fd = -1;
}

bool out_finish(OutFile& f, DirWork& w, u32 idx, Worker&, bool ok, const Entry* attrs, const XattrSet* xattrs) {
  OutputLifecycle lifecycle;
  if (!lifecycle || output_shutdown) { f.fd = f.dir_fd = f.stage_fd = -1; return false; }
  if (ok && !item_preview_source_valid(f.item)) { out_abort(f); return false; }
  const Options& o = g_opt;
  Entry s = attrs ? *attrs : w.src.e[idx];
  auto refresh_target = [&] {
    if (!f.item || !g_app_conflict_recheck) return;
    f.path = f.item->destination; f.name = w.dst_name(idx);
    f.existed = f.item->expected_destination.exists;
    if (!o.perms) {
      s.mode = f.item->expected_destination.exists && (f.item->expected_destination.mode & S_IFMT) == S_IFREG
        ? f.item->expected_destination.mode & 07777 : incoming_mode(f.item->source_mode, s.type);
    }
  };
  if (f.item) f.item->size.store(s.size);
  if (!ok) { out_abort(f, o.partial); return false; }
  if (!item_destination_valid(f.item)) { out_abort(f); return false; }
  refresh_target();
  bool reused = !f.temp && f.existed;
  u32 final_mode = s.mode;
  if (o.acls && !o.perms && !f.existed) {
    struct stat created;
    if (fstat(f.fd, &created) != 0) { file_io_error(errno, f.path.c_str(), "stat inherited permissions"); out_abort(f); return false; }
    final_mode &= created.st_mode & 07777;
  }
  if ((reused || o.sparse || f.stage_fd >= 0) && f.size >= 0 && ftruncate(f.fd, f.size) != 0) {
    file_io_error(errno, f.path.c_str(), "truncate");
    out_abort(f);
    return false;
  }
  if (o.sparse && !sparse_compact(f.fd, &g_stop)) {
    file_io_error(errno, f.path.c_str(), "finish sparse allocation");
    out_abort(f);
    return false;
  }
  MetadataActivity metadata;
  if (o.group && (reused || s.gid != w.dgid) && can_set_gid(s.gid)) check_attr(fchown(f.fd, (uid_t)-1, s.gid), f.path.c_str(), "ownership");
  if (o.owner && o.am_root && (reused || s.uid != my_uid)) check_attr(fchown(f.fd, s.uid, (gid_t)-1), f.path.c_str(), "ownership");
  if (o.acls || reused || f.created_mode != final_mode) check_attr(fchmod(f.fd, final_mode), f.path.c_str(), "permissions");
  if (o.acls) apply_fd_acls((xattrs ? *xattrs : w.src_xattrs[idx]).acl(), f.fd, f.path, T_REG, final_mode);
  if (o.xattrs) apply_fd_xattrs(xattrs ? *xattrs : w.src_xattrs[idx], f.fd, f.path, T_REG,
                              w.receiver_filter ? *w.receiver_filter : o.filters, f.temp || !f.existed);
  if (preserve_crtime(s)) check_attr(fd_crtime(f.fd, s.crtime), f.path.c_str(), "creation time");
  if (o.times || o.atimes) {
    timespec ts[2] = {{o.atimes ? s.atime : 0, o.atimes ? 0L : UTIME_OMIT},
                      {o.times ? s.mtime : 0, o.times ? (long)s.mtime_ns : UTIME_OMIT}};
    check_attr(futimens(f.fd, ts), f.path.c_str(), "times");
  }
  struct stat published;
  bool have_published = o.hard_links && fstat(f.fd, &published) == 0;
  u32 desired_flags = o.fileflags ? s.fileflags : f.clone_fileflags;
  bool flags_requested = o.fileflags || f.cloned_flags;
  bool defer_links = hardlink_participant(w, idx);
  int immutable_fd = -1;
  if (flags_requested) {
    if (f.temp && !defer_links && blocking_fileflags(desired_flags)) {
      immutable_fd = fcntl(f.fd, F_DUPFD_CLOEXEC, 0);
      if (immutable_fd < 0) { file_io_error(errno, f.path.c_str(), "retain flags descriptor"); out_abort(f); return false; }
    }
    u32 preliminary = f.temp ? desired_flags & ~blocking_fileflags(desired_flags) : desired_flags;
    check_attr(fd_fileflags(f.fd, preliminary, defer_links && !f.temp), f.path.c_str(), "file flags");
  }
  // Metadata work can block; recheck after it, immediately before publication.
  if (!item_destination_valid(f.item)) {
    if (immutable_fd >= 0) close(immutable_fd);
    out_abort(f);
    return false;
  }
  refresh_target();
  if (f.item && !o.perms && s.mode != final_mode) {
    check_attr(fchmod(f.fd, s.mode), f.path.c_str(), "permissions"); final_mode = s.mode;
  }
  int fd = f.fd;
  f.fd = -1;
  int closed = close(fd);
  {
    std::lock_guard<std::mutex> lock(open_outputs_mu);
    open_outputs.at(f.output_id).fd_open = false;
  }
  if (closed != 0) {
    int error = errno;
    if (immutable_fd >= 0) close(immutable_fd);
    file_io_error(error, f.path.c_str(), "close");
    forget_output(f);
    out_abort(f);
    return false;
  }
  for (;;) {
    bool exclusive = f.item && f.item->expected_destination.known && !f.item->expected_destination.exists;
    if (!item_preview_source_valid(f.item)) {
      if (immutable_fd >= 0) close(immutable_fd);
      forget_output(f); out_abort(f); return false;
    }
    if (f.item && (!item_destination_valid(f.item, false, exclusive) || !validate_output_ownership(f))) {
      if (immutable_fd >= 0) close(immutable_fd);
      forget_output(f); out_abort(f); return false;
    }
    refresh_target();
    if (f.item && !o.perms && s.mode != final_mode) {
      check_attr(fchmod(f.ownership_fd, s.mode), f.path.c_str(), "permissions"); final_mode = s.mode;
    }
    if (f.item && g_app_conflict_recheck && f.item->expected_destination.exists &&
        (f.item->expected_destination.mode & S_IFMT) == S_IFDIR) {
      if (unlinkat(f.dir_fd, f.name.c_str(), AT_REMOVEDIR) == 0) {
        f.item->expected_destination = DestinationRevision::absent(); continue;
      }
      int error = errno;
      if (error == ENOTEMPTY || error == EEXIST || error == ENOTDIR || error == ENOENT) {
        if (g_app_conflict_recheck(f.item, {})) continue;
      } else file_io_error(error, f.path.c_str(), "replace destination directory");
      if (immutable_fd >= 0) close(immutable_fd);
      forget_output(f); out_abort(f); return false;
    }
    exclusive = f.item && !f.item->expected_destination.exists;
    if (f.stage_fd >= 0) {
      auto expected = f.item->expected_destination;
      auto path = f.path;
      if (!app_partials::preparing_publication(f) || !item_preview_source_valid(f.item) || !item_destination_valid(f.item, false, exclusive) || !validate_output_ownership(f)) {
        if (immutable_fd >= 0) close(immutable_fd);
        forget_output(f); out_abort(f, o.partial); return false;
      }
      refresh_target();
      // Digest/metadata work can block. A new conflict choice requires another
      // intent tied to its actual output and freshly observed target.
      if (path != f.path || !(expected == f.item->expected_destination)) continue;
    }
    int stage = f.stage_fd >= 0 ? f.stage_fd : f.dir_fd;
    int published_status = !f.temp ? 0 : exclusive
      ? destination_rename_noreplace(stage, f.tmp_name.c_str(), f.dir_fd, f.name.c_str())
      : renameat(stage, f.tmp_name.c_str(), f.dir_fd, f.name.c_str());
    if (published_status == 0) break;
    int error = errno;
    if (exclusive && error == EEXIST && g_app_conflict_recheck) {
      if (g_app_conflict_recheck(f.item, {})) continue;
      if (immutable_fd >= 0) close(immutable_fd);
      forget_output(f); out_abort(f); return false;
    }
    if (immutable_fd >= 0) close(immutable_fd);
    if (exclusive && error == EEXIST) item_destination_changed(f.item, error);
    else file_io_error(error, f.path.c_str(), exclusive ? "publish without replace" : "rename");
    forget_output(f); out_abort(f); return false;
  }
  if (immutable_fd >= 0) {
    check_attr(fd_fileflags(immutable_fd, desired_flags), f.path.c_str(), "file flags");
    close(immutable_fd);
  }
  forget_output(f);
  if (f.stage_fd >= 0) { app_partials::published(f); close(f.stage_fd); f.stage_fd = -1; }
  if (f.ownership_fd >= 0) close(f.ownership_fd);
  f.ownership_fd = -1;
  close(f.dir_fd);
  f.dir_fd = -1;
  w.modified.store(true, std::memory_order_relaxed);
  if (f.basis_identity) {
    // A stable retry can change an omitted owner/group after the list was
    // compared. Itemize its final incoming identity against the original inode.
    Entry& listed = w.src.e[idx];
    listed.item_flags &= (u8)~(IF_OWNER | IF_GROUP);
    if (o.owner && o.am_root && f.basis_uid != s.uid) listed.item_flags |= IF_OWNER;
    if (o.group && f.basis_gid != s.gid && can_set_gid(s.gid)) listed.item_flags |= IF_GROUP;
  }
  if (have_published) hardlink_complete(w, idx, s, &published, f.cloned_flags && defer_links);
  if (f.item) { f.item->applied.store(true); f.item->published.store(true); }
  return true;
}

bool clone_copy(DirWork& w, u32 idx, const char* source, unsigned flags, Worker& t) {
  if (app_partials::active()) return false;
#ifdef __APPLE__
  struct stat resident;
  if (lstat(source, &resident) != 0 || (resident.st_flags & SF_DATALESS)) return false;
  OutputLifecycle lifecycle;
  if (!lifecycle) return false;
  OutFile f;
  Entry fresh;
  int source_fd = -1;
  struct stat before;
  const bool snapshot = !g_opt.perms || g_opt.hard_links || metadata_enabled() || g_opt.atimes || g_opt.crtimes || g_opt.fileflags || !g_opt.chmod_rules.empty() || g_opt.ownership.requested();
  if (snapshot) {
    source_fd = open(source, O_RDONLY | O_CLOEXEC | read_time_flags() | (g_opt.copy_links || !w.src_paths.empty() ? 0 : O_NOFOLLOW));
    if (source_fd < 0 || fstat(source_fd, &before) != 0 || !S_ISREG(before.st_mode)) {
      if (source_fd >= 0) close(source_fd);
      return false;
    }
    fresh = source_snapshot(w.src.e[idx], before);
    if (metadata_enabled()) {
      const auto& context = w.source_contexts.empty() ? w.source_filter : w.source_contexts[idx];
      w.src_xattrs[idx] = source_fd_xattrs(source_fd, source, T_REG, context ? *context : g_opt.filters);
      if (!w.src_xattrs[idx].complete) { close(source_fd); return false; }
    }
  }
  auto close_source = [&] { if (source_fd >= 0) close(source_fd); source_fd = -1; };
  if (!out_open(f, w, idx, t, true)) { close_source(); return false; }
  // Reserve a unique name and retain its directory while the clone replaces the
  // reservation. The kernel refuses any unexpected new occupant of that name.
  unlinkat(f.dir_fd, f.tmp_name.c_str(), 0);
  if (clonefileat(AT_FDCWD, source, f.dir_fd, f.tmp_name.c_str(), flags) != 0) {
    int error = errno;
    if (error == ENOSPC || error == EDQUOT) file_io_error(error, f.path.c_str(), "clonefile");
    out_abort(f);
    errno = error;
    close_source();
    return false;
  }
  int flags_fd = openat(f.dir_fd, f.tmp_name.c_str(), O_EVTONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
  struct stat clone_stat;
  if (flags_fd < 0 || fstat(flags_fd, &clone_stat) != 0 || !S_ISREG(clone_stat.st_mode) || (clone_stat.st_flags & SF_DATALESS)) {
    if (flags_fd >= 0) close(flags_fd);
    close_source();
    out_abort(f);
    return false;
  }
  f.clone_fileflags = clone_stat.st_flags;
  f.cloned_flags = blocking_fileflags(clone_stat.st_flags) != 0;
  if (f.cloned_flags && fd_fileflags(flags_fd, clone_stat.st_flags & ~blocking_fileflags(clone_stat.st_flags)) != 0) {
    close(flags_fd); close_source(); out_abort(f); return false;
  }
  // A read-only source produces a read-only clone. Open the private temporary
  // inode for finalization; out_finish restores the desired mode before rename.
  if (!(clone_stat.st_mode & S_IWUSR) && fchmod(flags_fd, (clone_stat.st_mode & 07777) | S_IWUSR) != 0) {
    close(flags_fd); close_source(); out_abort(f); return false;
  }
  close(flags_fd);
  if (source_fd >= 0 && (!source_unchanged(source_fd, source, before) ||
      (g_opt.xattrs && !source_xattrs_unchanged(w.src_xattrs[idx], source)))) {
    close_source();
    out_abort(f);
    errno = ESTALE;
    return false;
  }
  close_source();
  int fd = openat(f.dir_fd, f.tmp_name.c_str(), O_WRONLY | O_NOFOLLOW | O_CLOEXEC | O_NONBLOCK);
  struct stat st;
  if (fd < 0 || fstat(fd, &st) != 0 || !S_ISREG(st.st_mode)) {
    if (fd >= 0) close(fd);
    out_abort(f);
    return false;
  }
  forget_output(f);
  close(f.fd);
  f.fd = fd;
  f.created_mode = st.st_mode & 07777;
  if (!register_output(f)) return false;
  return out_finish(f, w, idx, t, true, snapshot ? &fresh : nullptr);
#else
  errno = ENOTSUP;
  return false;
#endif
}

bool write_whole(DirWork& w, u32 idx, const char* data, size_t len, Worker& t) {
  static thread_local OutFile o;  // reuse path buffers
  if (!out_open(o, w, idx, t)) return false;
  o.size = (i64)len;
  bool ok = out_write(o, data, len, 0);
  if (!ok) file_io_error(errno, o.path.c_str(), "write");
  return out_finish(o, w, idx, t, ok);
}

void note_item(DirWork& w, u32 idx, const char* code, i64 bytes, Worker& t, i64 size) {
  if (!output_enabled()) return;
  const Entry& entry = w.src.e[idx];
  std::string source;
  // A remote receiver has source paths only for logging, never for filesystem use.
  if (!w.output_sources.empty()) source = w.output_sources[idx];
  else if (!w.src_path.empty() || !w.src_paths.empty()) src_path_of(w, idx, source);
  if (hardlink_defer(w, idx, {item_code(code, entry), rel_join(w.rel, w.src.name_sv(entry)), source,
       entry.type == T_LNK ? w.src.link(entry) : "", entry.type, size < 0 ? entry.size : size, bytes})) return;
  item(t, code, rel_join(w.rel, w.src.name_sv(entry)), entry, source,
       entry.type == T_LNK ? w.src.link(entry) : nullptr, bytes, size);
}

void note_directory(DirWork& w, const Entry* before, bool created, Worker& t, bool alternate) {
  if (!output_enabled()) return;
  const Options& o = g_opt;
  Entry source = w.attrs;
  source.fileflags_differ = o.fileflags && before && source.fileflags != before->fileflags;
  char code[12] = ".d.........";
  if (alternate) code[0] = 'c';
  bool changed = created || source.fileflags_differ;
  if (created) memcpy(code, "cd+++++++++", 11);
  else if (before) {
    if (o.times && !o.omit_dir_times && !same_secs(source, *before)) code[4] = 't', changed = true;
    // Directory events precede attribute writes, unlike metadata-only files.
    if (o.perms && source.mode != before->mode) code[5] = 'p', changed = true;
    if (o.owner && o.am_root && source.uid != before->uid) code[6] = 'o', changed = true;
    if (o.group && source.gid != before->gid && can_set_gid(source.gid)) code[7] = 'g', changed = true;
    code[8] = extra_time_code(source, *before);
    if (code[8] != '.') changed = true;
    if (source.item_flags & IF_ACL) code[9] = 'a', changed = true;
    if (source.item_flags & IF_XATTR) code[10] = 'x', changed = true;
  }
  if (!changed && o.output_unchanged) memset(code + 2, ' ', 9);
  else if (!changed || (!created && !o.output_attrs)) return;
  item(t, code, w.rel, source, w.attr_source.empty() ? w.src_path : w.attr_source);
  w.directory_reported = true;
}

void note_transferred(DirWork& w, u32 idx, i64 bytes, Worker& t, i64 final_size) {
  const Options& o = g_opt;
  const Entry& s = w.src.e[idx];
  g_stats.xfer_files.fetch_add(1, std::memory_order_relaxed);
  g_stats.receiver_completed_bytes.fetch_add((u64)(final_size < 0 ? s.size : final_size), std::memory_order_relaxed);
  if (!(s.flags & EF_EXISTS)) g_stats.created_files.fetch_add(1, std::memory_order_relaxed);
  if (!output_enabled()) return;
  char code[12] = ">f+++++++++";
  if (o.pushing) code[0] = '<';
  if (((s.flags & EF_EXISTS) || s.link_basis != 255) && !(s.item_flags & IF_NEW_TYPE)) {
    memcpy(code + 2, ".........", 9);
    if (o.checksum) code[2] = 'c';
    if (s.flags & EF_DIFF_SIZE) code[3] = 's';
    if ((s.flags & EF_DIFF_TIME) || !o.times) code[4] = o.times ? 't' : 'T';
    if (s.item_flags & IF_PERMS) code[5] = 'p';
    if (s.item_flags & IF_OWNER) code[6] = 'o';
    if (s.item_flags & IF_GROUP) code[7] = 'g';
    code[8] = s.time_flags == 3 ? 'b' : s.time_flags == 1 ? 'u' : s.time_flags == 2 ? 'n' : '.';
    if (s.item_flags & IF_ACL) code[9] = 'a';
    if (s.item_flags & IF_XATTR) code[10] = 'x';
  }
  note_item(w, idx, code, bytes, t, final_size);
}
