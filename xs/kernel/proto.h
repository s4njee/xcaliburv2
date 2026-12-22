/* SPDX-License-Identifier: GPL-2.0 OR MIT */
/*
 * The xsfs wire codec (xs/docs/xsfs-protocol.md, draft 1).
 *
 * Plain C with no kernel calls, so tests/xsfs/golden_test.c builds it in userspace and checks
 * it against the same sample frames as the Rust codec. Every decoder checks bounds: a field
 * past the end of the body sets `bad` and reads as zero, and callers check `bad` once at the
 * end.
 */
#ifndef XSFS_PROTO_H
#define XSFS_PROTO_H

#ifdef __KERNEL__
#include <linux/string.h>
#include <linux/types.h>
#else
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
typedef uint8_t u8;
typedef uint16_t u16;
typedef uint32_t u32;
typedef uint64_t u64;
typedef int64_t s64;
#endif

#define XSFS_PORT 7470
#define XSFS_MAGIC_HELLO 0x31465358u /* "XSF1" */
#define XSFS_VERSION 1
#define XSFS_HDR_LEN 24
#define XSFS_HANDLE_LEN 16
#define XSFS_ATTR_LEN 104
#define XSFS_MIN_FRAME 4096
#define XSFS_NAME_MAX 255
#define XSFS_FLAG_REPLY 0x1

enum xsfs_op {
	XSFS_OP_HELLO = 1,
	XSFS_OP_MOUNT = 2,
	XSFS_OP_GETATTR = 3,
	XSFS_OP_LOOKUP = 4,
	XSFS_OP_READDIR = 5,
	XSFS_OP_READ = 6,
	XSFS_OP_STATFS = 7,
};

enum xsfs_status {
	XSFS_OK = 0,
	XSFS_ERR_PERM = 1,
	XSFS_ERR_NOENT = 2,
	XSFS_ERR_IO = 5,
	XSFS_ERR_ACCES = 13,
	XSFS_ERR_EXIST = 17,
	XSFS_ERR_XDEV = 18,
	XSFS_ERR_NOTDIR = 20,
	XSFS_ERR_ISDIR = 21,
	XSFS_ERR_INVAL = 22,
	XSFS_ERR_FBIG = 27,
	XSFS_ERR_NOSPC = 28,
	XSFS_ERR_ROFS = 30,
	XSFS_ERR_NAMETOOLONG = 36,
	XSFS_ERR_NOTEMPTY = 39,
	XSFS_ERR_STALE = 70,
	XSFS_ERR_BADCOOKIE = 10001,
	XSFS_ERR_BADHANDLE = 10002,
	XSFS_ERR_PROTO = 10003,
	XSFS_ERR_NOTSUPP = 10004,
	XSFS_ERR_SERVERFAULT = 10005,
};

enum xsfs_dtype {
	XSFS_DT_UNKNOWN = 0,
	XSFS_DT_REG = 1,
	XSFS_DT_DIR = 2,
	XSFS_DT_LNK = 3,
	XSFS_DT_CHR = 4,
	XSFS_DT_BLK = 5,
	XSFS_DT_FIFO = 6,
	XSFS_DT_SOCK = 7,
};

struct xsfs_hdr {
	u32 length;
	u16 opcode;
	u16 flags;
	u64 id;
	u32 status;
};

struct xsfs_handle {
	u8 b[XSFS_HANDLE_LEN];
};

struct xsfs_attr {
	u32 mode, nlink, uid, gid, rdev_major, rdev_minor;
	u64 size, blocks, ino, change;
	s64 atime_sec, mtime_sec, ctime_sec;
	u32 atime_nsec, mtime_nsec, ctime_nsec, blksize;
};

struct xsfs_hello {
	u32 magic;
	u16 min_version, max_version;
	u32 max_frame, max_io;
	u16 credits;
	u64 caps;
};

struct xsfs_hello_reply {
	u16 version, credits;
	u32 max_frame, max_io;
	u64 caps, epoch;
};

struct xsfs_statfs {
	u64 blocks, bfree, bavail, files, ffree;
	u32 bsize, namemax;
};

/* One READDIR entry; `name` points into the reply body. */
struct xsfs_dirent {
	u64 next, ino;
	u8 type;
	u16 name_len;
	const u8 *name;
};

/* A window over a frame being written or read. */
struct xsfs_buf {
	u8 *p;
	size_t len, pos;
	bool bad;
};

static inline void xsfs_buf_init(struct xsfs_buf *b, void *p, size_t len)
{
	b->p = p;
	b->len = len;
	b->pos = 0;
	b->bad = false;
}

/* Room for n more bytes, or mark the buffer bad. */
static inline u8 *xsfs_take(struct xsfs_buf *b, size_t n)
{
	u8 *at;

	if (b->bad || n > b->len - b->pos) {
		b->bad = true;
		return NULL;
	}
	at = b->p + b->pos;
	b->pos += n;
	return at;
}

/* Step over reserved bytes. */
static inline void xsfs_skip(struct xsfs_buf *b, size_t n)
{
	xsfs_take(b, n);
}

static inline void xsfs_put_uint(struct xsfs_buf *b, u64 v, size_t n)
{
	u8 *at = xsfs_take(b, n);
	size_t i;

	if (at)
		for (i = 0; i < n; i++)
			at[i] = (u8)(v >> (8 * i));
}

static inline u64 xsfs_get_uint(struct xsfs_buf *b, size_t n)
{
	const u8 *at = xsfs_take(b, n);
	u64 v = 0;
	size_t i;

	if (at)
		for (i = 0; i < n; i++)
			v |= (u64)at[i] << (8 * i);
	return v;
}

#define xsfs_put_u8(b, v) xsfs_put_uint(b, v, 1)
#define xsfs_put_u16(b, v) xsfs_put_uint(b, v, 2)
#define xsfs_put_u32(b, v) xsfs_put_uint(b, v, 4)
#define xsfs_put_u64(b, v) xsfs_put_uint(b, v, 8)
#define xsfs_get_u8(b) ((u8)xsfs_get_uint(b, 1))
#define xsfs_get_u16(b) ((u16)xsfs_get_uint(b, 2))
#define xsfs_get_u32(b) ((u32)xsfs_get_uint(b, 4))
#define xsfs_get_u64(b) xsfs_get_uint(b, 8)

static inline void xsfs_put_bytes(struct xsfs_buf *b, const void *src, size_t n)
{
	u8 *at = xsfs_take(b, n);

	if (at && n)
		memcpy(at, src, n);
}

static inline void xsfs_put_string(struct xsfs_buf *b, const char *s, size_t n)
{
	if (n > 0xffff) {
		b->bad = true;
		return;
	}
	xsfs_put_u16(b, n);
	xsfs_put_bytes(b, s, n);
}

/* A string's bytes, left in place; NULL (and bad) if it overruns the body. */
static inline const u8 *xsfs_get_string(struct xsfs_buf *b, u16 *len)
{
	*len = xsfs_get_u16(b);
	return xsfs_take(b, *len);
}

static inline void xsfs_put_hdr(struct xsfs_buf *b, const struct xsfs_hdr *h)
{
	xsfs_put_u32(b, h->length);
	xsfs_put_u16(b, h->opcode);
	xsfs_put_u16(b, h->flags);
	xsfs_put_u64(b, h->id);
	xsfs_put_u32(b, h->status);
	xsfs_put_u32(b, 0);
}

static inline void xsfs_get_hdr(struct xsfs_buf *b, struct xsfs_hdr *h)
{
	h->length = xsfs_get_u32(b);
	h->opcode = xsfs_get_u16(b);
	h->flags = xsfs_get_u16(b);
	h->id = xsfs_get_u64(b);
	h->status = xsfs_get_u32(b);
	xsfs_skip(b, 4);
}

/* Fill in a frame's length once its body is written; the header is at the start of b. */
static inline void xsfs_finish(struct xsfs_buf *b)
{
	size_t i;

	if (b->bad || b->len < XSFS_HDR_LEN)
		return;
	for (i = 0; i < 4; i++)
		b->p[i] = (u8)(b->pos >> (8 * i));
}

static inline void xsfs_put_handle(struct xsfs_buf *b, const struct xsfs_handle *h)
{
	xsfs_put_bytes(b, h->b, XSFS_HANDLE_LEN);
}

static inline void xsfs_get_handle(struct xsfs_buf *b, struct xsfs_handle *h)
{
	const u8 *at = xsfs_take(b, XSFS_HANDLE_LEN);

	if (at)
		memcpy(h->b, at, XSFS_HANDLE_LEN);
	else
		memset(h->b, 0, XSFS_HANDLE_LEN);
}

static inline void xsfs_put_attr(struct xsfs_buf *b, const struct xsfs_attr *a)
{
	xsfs_put_u32(b, a->mode);
	xsfs_put_u32(b, a->nlink);
	xsfs_put_u32(b, a->uid);
	xsfs_put_u32(b, a->gid);
	xsfs_put_u32(b, a->rdev_major);
	xsfs_put_u32(b, a->rdev_minor);
	xsfs_put_u64(b, a->size);
	xsfs_put_u64(b, a->blocks);
	xsfs_put_u64(b, a->ino);
	xsfs_put_u64(b, a->change);
	xsfs_put_u64(b, (u64)a->atime_sec);
	xsfs_put_u32(b, a->atime_nsec);
	xsfs_put_u32(b, a->blksize);
	xsfs_put_u64(b, (u64)a->mtime_sec);
	xsfs_put_u32(b, a->mtime_nsec);
	xsfs_put_u32(b, 0);
	xsfs_put_u64(b, (u64)a->ctime_sec);
	xsfs_put_u32(b, a->ctime_nsec);
	xsfs_put_u32(b, 0);
}

static inline void xsfs_get_attr(struct xsfs_buf *b, struct xsfs_attr *a)
{
	a->mode = xsfs_get_u32(b);
	a->nlink = xsfs_get_u32(b);
	a->uid = xsfs_get_u32(b);
	a->gid = xsfs_get_u32(b);
	a->rdev_major = xsfs_get_u32(b);
	a->rdev_minor = xsfs_get_u32(b);
	a->size = xsfs_get_u64(b);
	a->blocks = xsfs_get_u64(b);
	a->ino = xsfs_get_u64(b);
	a->change = xsfs_get_u64(b);
	a->atime_sec = (s64)xsfs_get_u64(b);
	a->atime_nsec = xsfs_get_u32(b);
	a->blksize = xsfs_get_u32(b);
	a->mtime_sec = (s64)xsfs_get_u64(b);
	a->mtime_nsec = xsfs_get_u32(b);
	xsfs_skip(b, 4);
	a->ctime_sec = (s64)xsfs_get_u64(b);
	a->ctime_nsec = xsfs_get_u32(b);
	xsfs_skip(b, 4);
}

static inline void xsfs_put_hello(struct xsfs_buf *b, const struct xsfs_hello *h)
{
	xsfs_put_u32(b, h->magic);
	xsfs_put_u16(b, h->min_version);
	xsfs_put_u16(b, h->max_version);
	xsfs_put_u32(b, h->max_frame);
	xsfs_put_u32(b, h->max_io);
	xsfs_put_u16(b, h->credits);
	xsfs_put_u16(b, 0);
	xsfs_put_u64(b, h->caps);
}

static inline void xsfs_get_hello_reply(struct xsfs_buf *b, struct xsfs_hello_reply *r)
{
	r->version = xsfs_get_u16(b);
	r->credits = xsfs_get_u16(b);
	r->max_frame = xsfs_get_u32(b);
	r->max_io = xsfs_get_u32(b);
	xsfs_skip(b, 4);
	r->caps = xsfs_get_u64(b);
	r->epoch = xsfs_get_u64(b);
}

static inline void xsfs_get_statfs(struct xsfs_buf *b, struct xsfs_statfs *s)
{
	s->blocks = xsfs_get_u64(b);
	s->bfree = xsfs_get_u64(b);
	s->bavail = xsfs_get_u64(b);
	s->files = xsfs_get_u64(b);
	s->ffree = xsfs_get_u64(b);
	s->bsize = xsfs_get_u32(b);
	s->namemax = xsfs_get_u32(b);
}

static inline void xsfs_get_dirent(struct xsfs_buf *b, struct xsfs_dirent *d)
{
	d->next = xsfs_get_u64(b);
	d->ino = xsfs_get_u64(b);
	d->type = xsfs_get_u8(b);
	xsfs_skip(b, 1);
	d->name = xsfs_get_string(b, &d->name_len);
}

#endif /* XSFS_PROTO_H */
