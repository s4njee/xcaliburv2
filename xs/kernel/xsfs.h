/* SPDX-License-Identifier: GPL-2.0 */
/* xsfs: the module's shared declarations. */
#ifndef XSFS_H
#define XSFS_H

#include <linux/completion.h>
#include <linux/fs.h>
#include <linux/list.h>
#include <linux/mutex.h>
#include <linux/semaphore.h>
#include <linux/socket.h>
#include <linux/spinlock.h>

#include "proto.h"

#define XSFS_SUPER_MAGIC 0x78736673 /* "xsfs" */

/* What a mount asked for, from its source and options. */
struct xsfs_mount_opts {
	char *host;       /* from host:/export */
	char *export;     /* the export's name, without the slash */
	char *servername; /* the name the server's certificate must carry; default host */
	char *addr;       /* the address to connect to; default host, which must then be one */
	u16 port;
	unsigned int timeo; /* seconds a request may wait for its reply */
};

/* One connection to a server, inside TLS, and the requests in flight on it. */
struct xsfs_session {
	struct socket *sock;
	struct file *file; /* the socket's file, which owns it */
	struct task_struct *receiver;
	struct mutex send_lock;
	spinlock_t lock; /* pending, dead */
	struct list_head pending;
	u64 next_id;
	bool dead;
	struct semaphore credits;
	unsigned long timeout; /* jiffies */
	u32 max_frame, max_io;
	struct completion handshake;
	int handshake_status;
	char *label; /* host:/export, for messages */
};

struct xsfs_sb_info {
	struct xsfs_session *session;
	struct xsfs_handle root;
};

struct xsfs_inode {
	struct xsfs_handle handle;
	u64 change;      /* the server's change value at the last attribute refresh */
	u64 data_change; /* the change value the page cache was filled under */
	struct inode vfs;
};

static inline struct xsfs_inode *XSFS_I(struct inode *inode)
{
	return container_of(inode, struct xsfs_inode, vfs);
}

static inline struct xsfs_session *XSFS_S(struct super_block *sb)
{
	return ((struct xsfs_sb_info *)sb->s_fs_info)->session;
}

/* session.c */
int xsfs_session_open(struct fs_context *fc, const struct xsfs_mount_opts *opts,
		      struct xsfs_session **out);
void xsfs_session_close(struct xsfs_session *s);
int xsfs_errno(u32 status);

/*
 * A request: a buffer with room for the header, which xsfs_call fills in. The reply's body
 * (after its header) comes back in *reply, to be freed with kvfree.
 */
struct xsfs_request {
	struct xsfs_buf b;
	u8 mem[XSFS_HDR_LEN + XSFS_HANDLE_LEN + 2 + XSFS_NAME_MAX + 32];
};

static inline struct xsfs_buf *xsfs_request_init(struct xsfs_request *r)
{
	xsfs_buf_init(&r->b, r->mem, sizeof(r->mem));
	r->b.pos = XSFS_HDR_LEN;
	return &r->b;
}

int xsfs_call(struct xsfs_session *s, u16 op, struct xsfs_request *req, void **reply,
	      size_t *reply_len);

/* inode.c */
int xsfs_init_inodecache(void);
void xsfs_destroy_inodecache(void);
extern const struct super_operations xsfs_super_ops;
struct inode *xsfs_iget(struct super_block *sb, const struct xsfs_handle *h,
			const struct xsfs_attr *a);

#endif /* XSFS_H */
