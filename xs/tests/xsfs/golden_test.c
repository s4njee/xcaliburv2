// SPDX-License-Identifier: GPL-2.0 OR MIT
/*
 * Checks the kernel's codec, kernel/proto.h, against the sample frames in golden/:
 * the requests the module writes must match byte for byte, and the replies it reads must
 * decode to the values the files' comments name.
 *
 *   cc -Wall -Wextra -Werror -o golden_test golden_test.c && ./golden_test golden
 */
#include <stdio.h>
#include <stdlib.h>

#include "../../kernel/proto.h"

static int failures;

#define CHECK(cond)                                                                    \
	do {                                                                           \
		if (!(cond)) {                                                         \
			fprintf(stderr, "%s:%d: %s: check failed: %s\n", __FILE__,     \
				__LINE__, current, #cond);                             \
			failures++;                                                    \
		}                                                                      \
	} while (0)

static const char *current;
static const char *dir;

/* The frame in DIR/NAME.hex: hex pairs, with `#` comments and whitespace skipped. */
static size_t load(const char *name, u8 *out, size_t cap)
{
	char path[512];
	size_t n = 0;
	FILE *f;
	int c, hi = -1;

	current = name;
	snprintf(path, sizeof(path), "%s/%s.hex", dir, name);
	f = fopen(path, "r");
	if (!f) {
		perror(path);
		exit(2);
	}
	while ((c = fgetc(f)) != EOF) {
		int v;

		if (c == '#') {
			while ((c = fgetc(f)) != EOF && c != '\n')
				;
			continue;
		}
		if (c >= '0' && c <= '9')
			v = c - '0';
		else if (c >= 'a' && c <= 'f')
			v = c - 'a' + 10;
		else
			continue;
		if (hi < 0) {
			hi = v;
		} else {
			if (n == cap)
				exit(2);
			out[n++] = (u8)(hi << 4 | v);
			hi = -1;
		}
	}
	fclose(f);
	return n;
}

static void reply_header(struct xsfs_buf *b, size_t n, u16 op, u64 id, u32 status)
{
	struct xsfs_hdr h;

	xsfs_get_hdr(b, &h);
	CHECK(h.length == n);
	CHECK(h.opcode == op);
	CHECK(h.flags == XSFS_FLAG_REPLY);
	CHECK(h.id == id);
	CHECK(h.status == status);
}

static void check_handle(const struct xsfs_handle *h, u8 first)
{
	int i;

	for (i = 0; i < XSFS_HANDLE_LEN; i++)
		CHECK(h->b[i] == (u8)(first + i));
}

static void hello_request(void)
{
	u8 want[256], got[256];
	size_t n = load("hello_request", want, sizeof(want));
	struct xsfs_hdr h = { .opcode = XSFS_OP_HELLO, .id = 1 };
	struct xsfs_hello hello = {
		.magic = XSFS_MAGIC_HELLO, .min_version = 1, .max_version = 1,
		.max_frame = 1052672, .max_io = 1048576, .credits = 64,
	};
	struct xsfs_buf b;

	xsfs_buf_init(&b, got, sizeof(got));
	xsfs_put_hdr(&b, &h);
	xsfs_put_hello(&b, &hello);
	xsfs_finish(&b);
	CHECK(!b.bad);
	CHECK(b.pos == n);
	CHECK(memcmp(got, want, n) == 0);
}

static void lookup_request(void)
{
	static const char name[] = "caf\xc3\xa9-\xff";
	u8 want[256], got[256];
	size_t n = load("lookup_request", want, sizeof(want));
	struct xsfs_hdr h = { .opcode = XSFS_OP_LOOKUP, .id = 0x1122334455667788ull };
	struct xsfs_handle dir_handle;
	struct xsfs_buf b;
	int i;

	for (i = 0; i < XSFS_HANDLE_LEN; i++)
		dir_handle.b[i] = (u8)(1 + i);
	xsfs_buf_init(&b, got, sizeof(got));
	xsfs_put_hdr(&b, &h);
	xsfs_put_handle(&b, &dir_handle);
	xsfs_put_string(&b, name, sizeof(name) - 1);
	xsfs_finish(&b);
	CHECK(!b.bad);
	CHECK(b.pos == n);
	CHECK(memcmp(got, want, n) == 0);
}

static void hello_reply(void)
{
	u8 f[256];
	size_t n = load("hello_reply", f, sizeof(f));
	struct xsfs_hello_reply r;
	struct xsfs_buf b;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_HELLO, 1, XSFS_OK);
	xsfs_get_hello_reply(&b, &r);
	CHECK(!b.bad && b.pos == n);
	CHECK(r.version == 1 && r.credits == 32);
	CHECK(r.max_frame == 266240 && r.max_io == 262144);
	CHECK(r.caps == 0 && r.epoch == 0x0123456789abcdefull);
}

static void lookup_reply(void)
{
	u8 f[256];
	size_t n = load("lookup_reply", f, sizeof(f));
	struct xsfs_handle h;
	struct xsfs_attr a;
	struct xsfs_buf b;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_LOOKUP, 0x1122334455667788ull, XSFS_OK);
	xsfs_get_handle(&b, &h);
	xsfs_get_attr(&b, &a);
	CHECK(!b.bad && b.pos == n);
	check_handle(&h, 0xa0);
	CHECK(a.mode == 0100644 && a.nlink == 2 && a.uid == 1000 && a.gid == 100);
	CHECK(a.rdev_major == 0 && a.rdev_minor == 0);
	CHECK(a.size == 5000000000ull && a.blocks == 8 && a.ino == 0x10000002aull);
	CHECK(a.change == 0xfeed);
	CHECK(a.atime_sec == 1766016000 && a.atime_nsec == 123456789 && a.blksize == 4096);
	CHECK(a.mtime_sec == -1 && a.mtime_nsec == 999999999);
	CHECK(a.ctime_sec == 0x100000000ll && a.ctime_nsec == 0);

	/* The attribute encoder (used by nothing in the module yet) writes the same bytes. */
	{
		u8 again[XSFS_ATTR_LEN];
		struct xsfs_buf w;

		xsfs_buf_init(&w, again, sizeof(again));
		xsfs_put_attr(&w, &a);
		CHECK(!w.bad && memcmp(again, f + XSFS_HDR_LEN + XSFS_HANDLE_LEN, XSFS_ATTR_LEN) == 0);
	}
}

static void readdir_reply(void)
{
	u8 f[256];
	size_t n = load("readdir_reply", f, sizeof(f));
	struct xsfs_dirent d;
	struct xsfs_buf b;
	u64 verifier;
	u32 count;
	u8 eof;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_READDIR, 9, XSFS_OK);
	verifier = xsfs_get_u64(&b);
	count = xsfs_get_u32(&b);
	eof = xsfs_get_u8(&b);
	xsfs_skip(&b, 3);
	CHECK(verifier == 0xdeadbeefcafef00dull && count == 2 && eof == 1);
	xsfs_get_dirent(&b, &d);
	CHECK(d.next == 1 && d.ino == 11 && d.type == XSFS_DT_DIR);
	CHECK(d.name_len == 3 && memcmp(d.name, "sub", 3) == 0);
	xsfs_get_dirent(&b, &d);
	CHECK(d.next == 2 && d.ino == 12 && d.type == XSFS_DT_REG);
	CHECK(d.name_len == 7 && memcmp(d.name, "a b.txt", 7) == 0);
	CHECK(!b.bad && b.pos == n);

	/* A third entry overruns the body: bad, and no name. */
	xsfs_get_dirent(&b, &d);
	CHECK(b.bad && d.name == NULL);
}

static void read_reply(void)
{
	u8 f[256];
	size_t n = load("read_reply", f, sizeof(f));
	struct xsfs_buf b;
	const u8 *data;
	u32 count;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_READ, 10, XSFS_OK);
	count = xsfs_get_u32(&b);
	CHECK(xsfs_get_u8(&b) == 1);
	xsfs_skip(&b, 3);
	data = xsfs_take(&b, count);
	CHECK(!b.bad && b.pos == n && count == 5 && memcmp(data, "hello", 5) == 0);
}

static void statfs_reply(void)
{
	u8 f[256];
	size_t n = load("statfs_reply", f, sizeof(f));
	struct xsfs_statfs s;
	struct xsfs_buf b;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_STATFS, 11, XSFS_OK);
	xsfs_get_statfs(&b, &s);
	CHECK(!b.bad && b.pos == n);
	CHECK(s.blocks == 1000 && s.bfree == 400 && s.bavail == 300);
	CHECK(s.files == 64 && s.ffree == 32 && s.bsize == 4096 && s.namemax == 255);
}

static void getattr_stale(void)
{
	u8 f[64];
	size_t n = load("getattr_stale", f, sizeof(f));
	struct xsfs_buf b;

	xsfs_buf_init(&b, f, n);
	reply_header(&b, n, XSFS_OP_GETATTR, 3, XSFS_ERR_STALE);
	CHECK(!b.bad && b.pos == n);

	/* A header cut short is bad, not read past. */
	xsfs_buf_init(&b, f, XSFS_HDR_LEN - 1);
	{
		struct xsfs_hdr h;

		xsfs_get_hdr(&b, &h);
		CHECK(b.bad);
	}
}

int main(int argc, char **argv)
{
	dir = argc > 1 ? argv[1] : "golden";
	hello_request();
	lookup_request();
	hello_reply();
	lookup_reply();
	readdir_reply();
	read_reply();
	statfs_reply();
	getattr_stale();
	if (failures) {
		fprintf(stderr, "%d checks failed\n", failures);
		return 1;
	}
	printf("golden_test: all frames match\n");
	return 0;
}
