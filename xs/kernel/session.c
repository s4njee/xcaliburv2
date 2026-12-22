// SPDX-License-Identifier: GPL-2.0
/*
 * xsfs sessions: one TCP connection per mount, inside TLS 1.3, carrying draft-1 frames
 * (xs/docs/xsfs-protocol.md).
 *
 * The module cannot run a TLS handshake. It connects the socket and hands it to a
 * userspace agent (tlshd, or xsfs-tlshd) through the kernel's handshake upcall; the agent
 * checks the server's certificate for the mount's server name and installs the session's
 * keys with kTLS. After that the module reads and writes plain frames.
 *
 * Requests carry an id. A receiver thread reads replies and completes the matching request.
 * A caller waits killably and for at most the mount's timeout; one that gives up forgets
 * its id, and the receiver drops the reply when it comes. When the connection fails, every
 * request in flight fails with EIO and so does every later one: gate 1 has no reconnect.
 */
#include <linux/err.h>
#include <linux/file.h>
#include <linux/fs_context.h>
#include <linux/in.h>
#include <linux/in6.h>
#include <linux/inet.h>
#include <linux/kthread.h>
#include <linux/net.h>
#include <linux/sched/signal.h>
#include <linux/slab.h>
#include <linux/uio.h>
#include <net/handshake.h>
#include <net/sock.h>

#include "xsfs.h"

#define XSFS_HANDSHAKE_MS 10000

struct xsfs_pending {
	struct list_head node;
	struct xsfs_pending *next_failed;
	u64 id;
	struct completion done;
	int err;   /* a transport error, or 0 */
	u32 status;
	void *body;
	size_t len;
};

int xsfs_errno(u32 status)
{
	switch (status) {
	case XSFS_OK: return 0;
	case XSFS_ERR_PERM: return -EPERM;
	case XSFS_ERR_NOENT: return -ENOENT;
	case XSFS_ERR_ACCES: return -EACCES;
	case XSFS_ERR_EXIST: return -EEXIST;
	case XSFS_ERR_XDEV: return -EXDEV;
	case XSFS_ERR_NOTDIR: return -ENOTDIR;
	case XSFS_ERR_ISDIR: return -EISDIR;
	case XSFS_ERR_INVAL: return -EINVAL;
	case XSFS_ERR_FBIG: return -EFBIG;
	case XSFS_ERR_NOSPC: return -ENOSPC;
	case XSFS_ERR_ROFS: return -EROFS;
	case XSFS_ERR_NAMETOOLONG: return -ENAMETOOLONG;
	case XSFS_ERR_NOTEMPTY: return -ENOTEMPTY;
	case XSFS_ERR_STALE: return -ESTALE;
	case XSFS_ERR_BADCOOKIE: return -EBADCOOKIE;
	case XSFS_ERR_BADHANDLE: return -EBADF;
	case XSFS_ERR_PROTO: return -EPROTO;
	case XSFS_ERR_NOTSUPP: return -EOPNOTSUPP;
	default: return -EIO;
	}
}

/*
 * Mark the session dead and fail every request in flight. Each is unlinked under the lock,
 * so a caller giving up at the same moment sees it already taken and waits for it.
 */
static void xsfs_session_kill(struct xsfs_session *s, int err)
{
	struct xsfs_pending *p, *tmp, *failed = NULL;
	bool was_dead;

	spin_lock(&s->lock);
	was_dead = s->dead;
	s->dead = true;
	list_for_each_entry_safe(p, tmp, &s->pending, node) {
		list_del_init(&p->node);
		p->next_failed = failed;
		failed = p;
	}
	spin_unlock(&s->lock);
	if (!was_dead && err != -ESHUTDOWN)
		pr_warn("xsfs: %s: connection lost (%d)\n", s->label, err);
	while (failed) {
		p = failed;
		failed = p->next_failed; /* p may be freed once it completes */
		p->err = -EIO;
		complete(&p->done);
	}
}

static int xsfs_recv_exact(struct socket *sock, void *buf, size_t len)
{
	while (len) {
		struct kvec iov = { .iov_base = buf, .iov_len = len };
		struct msghdr msg = { .msg_flags = MSG_NOSIGNAL };
		int n = kernel_recvmsg(sock, &msg, &iov, 1, len, MSG_WAITALL | MSG_NOSIGNAL);

		if (n < 0)
			return n;
		if (n == 0)
			return -ECONNRESET;
		buf += n;
		len -= n;
	}
	return 0;
}

static int xsfs_send_all(struct socket *sock, const void *buf, size_t len)
{
	while (len) {
		struct kvec iov = { .iov_base = (void *)buf, .iov_len = len };
		struct msghdr msg = { .msg_flags = MSG_NOSIGNAL };
		int n = kernel_sendmsg(sock, &msg, &iov, 1, len);

		if (n < 0)
			return n;
		if (n == 0)
			return -EIO;
		buf += n;
		len -= n;
	}
	return 0;
}

static int xsfs_receiver(void *data)
{
	struct xsfs_session *s = data;
	u8 head[XSFS_HDR_LEN];
	int err;

	for (;;) {
		struct xsfs_pending *p, *found = NULL;
		struct xsfs_hdr h;
		struct xsfs_buf b;
		void *body = NULL;
		size_t len;

		err = xsfs_recv_exact(s->sock, head, sizeof(head));
		if (err)
			break;
		xsfs_buf_init(&b, head, sizeof(head));
		xsfs_get_hdr(&b, &h);
		if (h.length < XSFS_HDR_LEN || h.length > READ_ONCE(s->max_frame) ||
		    h.flags != XSFS_FLAG_REPLY) {
			pr_warn("xsfs: %s: bad reply header (length %u, flags %#x)\n", s->label,
				h.length, h.flags);
			err = -EPROTO;
			break;
		}
		len = h.length - XSFS_HDR_LEN;
		if (len) {
			body = kvmalloc(len, GFP_KERNEL);
			if (!body) {
				err = -ENOMEM;
				break;
			}
			err = xsfs_recv_exact(s->sock, body, len);
			if (err) {
				kvfree(body);
				break;
			}
		}
		spin_lock(&s->lock);
		list_for_each_entry(p, &s->pending, node) {
			if (p->id == h.id) {
				list_del_init(&p->node);
				found = p;
				break;
			}
		}
		spin_unlock(&s->lock);
		if (!found) {
			/* Its caller gave up on it. */
			kvfree(body);
			continue;
		}
		found->status = h.status;
		found->body = body;
		found->len = len;
		complete(&found->done);
	}
	xsfs_session_kill(s, err);
	/* Stay until xsfs_session_close stops this thread, so it can always do so. */
	for (;;) {
		set_current_state(TASK_INTERRUPTIBLE);
		if (kthread_should_stop())
			break;
		schedule();
	}
	__set_current_state(TASK_RUNNING);
	return 0;
}

int xsfs_call(struct xsfs_session *s, u16 op, struct xsfs_request *req, void **reply,
	      size_t *reply_len)
{
	struct xsfs_pending *p;
	struct xsfs_hdr h = { .opcode = op };
	struct xsfs_buf head;
	long left;
	int err;

	*reply = NULL;
	*reply_len = 0;
	if (req->b.bad)
		return -EINVAL;
	if (READ_ONCE(s->dead))
		return -EIO;
	if (down_killable(&s->credits))
		return -EINTR;
	p = kzalloc(sizeof(*p), GFP_KERNEL);
	if (!p) {
		up(&s->credits);
		return -ENOMEM;
	}
	init_completion(&p->done);
	INIT_LIST_HEAD(&p->node);

	spin_lock(&s->lock);
	if (s->dead) {
		spin_unlock(&s->lock);
		err = -EIO;
		goto out;
	}
	p->id = ++s->next_id;
	list_add_tail(&p->node, &s->pending);
	spin_unlock(&s->lock);

	h.id = p->id;
	h.length = req->b.pos;
	xsfs_buf_init(&head, req->mem, XSFS_HDR_LEN);
	xsfs_put_hdr(&head, &h);

	mutex_lock(&s->send_lock);
	err = xsfs_send_all(s->sock, req->mem, req->b.pos);
	mutex_unlock(&s->send_lock);
	if (err) {
		/* A frame cut short leaves the stream unusable. */
		xsfs_session_kill(s, err);
		wait_for_completion(&p->done);
		err = -EIO;
		goto out;
	}

	left = wait_for_completion_killable_timeout(&p->done, s->timeout);
	if (left <= 0) {
		bool mine;

		spin_lock(&s->lock);
		mine = !list_empty(&p->node);
		if (mine)
			list_del_init(&p->node);
		spin_unlock(&s->lock);
		if (mine) {
			err = left == 0 ? -ETIMEDOUT : -EINTR;
			if (left == 0)
				pr_warn_ratelimited("xsfs: %s: no reply to op %u in %lu s\n",
						    s->label, op, s->timeout / HZ);
			goto out;
		}
		/* The receiver has taken it and is completing it now. */
		wait_for_completion(&p->done);
	}
	if (p->err) {
		err = p->err;
		kvfree(p->body);
		goto out;
	}
	err = xsfs_errno(p->status);
	if (err) {
		kvfree(p->body);
		goto out;
	}
	*reply = p->body;
	*reply_len = p->len;
out:
	kfree(p);
	up(&s->credits);
	return err;
}

static void xsfs_handshake_done(void *data, int status, key_serial_t peerid)
{
	struct xsfs_session *s = data;

	s->handshake_status = status;
	complete(&s->handshake);
}

static int xsfs_parse_addr(const char *text, u16 port, struct sockaddr_storage *ss, int *len)
{
	struct sockaddr_in *sin = (struct sockaddr_in *)ss;
	struct sockaddr_in6 *sin6 = (struct sockaddr_in6 *)ss;

	memset(ss, 0, sizeof(*ss));
	if (in4_pton(text, -1, (u8 *)&sin->sin_addr, '\0', NULL)) {
		sin->sin_family = AF_INET;
		sin->sin_port = htons(port);
		*len = sizeof(*sin);
		return 0;
	}
	if (in6_pton(text, -1, (u8 *)&sin6->sin6_addr, '\0', NULL)) {
		sin6->sin6_family = AF_INET6;
		sin6->sin6_port = htons(port);
		*len = sizeof(*sin6);
		return 0;
	}
	return -EINVAL;
}

/* Hand the connected socket to the handshake agent and wait for it. */
static int xsfs_tls_handshake(struct fs_context *fc, struct xsfs_session *s,
			      const char *servername)
{
	struct tls_handshake_args args = {
		.ta_sock = s->sock,
		.ta_done = xsfs_handshake_done,
		.ta_data = s,
		.ta_peername = servername,
		.ta_timeout_ms = XSFS_HANDSHAKE_MS,
		.ta_keyring = TLS_NO_KEYRING,
		.ta_my_cert = TLS_NO_CERT,
		.ta_my_privkey = TLS_NO_PRIVKEY,
	};
	long left;
	int err;

	init_completion(&s->handshake);
	err = tls_client_hello_x509(&args, GFP_KERNEL);
	if (err == -ESRCH) {
		errorfc(fc, "no TLS handshake agent is running (tlshd or xsfs-tlshd)");
		return err;
	}
	if (err) {
		errorfc(fc, "the TLS handshake could not start (%d)", err);
		return err;
	}

	left = wait_for_completion_killable_timeout(&s->handshake,
						    msecs_to_jiffies(XSFS_HANDSHAKE_MS + 2000));
	if (left <= 0) {
		/* If the cancel misses, the agent is finishing: wait for its answer. */
		if (tls_handshake_cancel(s->sock->sk)) {
			if (left == 0)
				errorfc(fc, "the TLS handshake with %s timed out", servername);
			return left == 0 ? -ETIMEDOUT : -EINTR;
		}
		wait_for_completion(&s->handshake);
	}
	switch (s->handshake_status) {
	case 0:
		return 0;
	case -EACCES:
	case -EKEYREJECTED:
		errorfc(fc, "TLS: the server's certificate is not valid for %s, or the server refused this client's", servername);
		return -EACCES;
	case -ETIMEDOUT:
		errorfc(fc, "the TLS handshake with %s timed out", servername);
		return -ETIMEDOUT;
	default:
		errorfc(fc, "the TLS handshake with %s failed (%d)", servername, s->handshake_status);
		return -EIO;
	}
}

/* HELLO: settle the version and the limits both ends keep to. */
static int xsfs_hello(struct fs_context *fc, struct xsfs_session *s)
{
	struct xsfs_hello hello = {
		.magic = XSFS_MAGIC_HELLO,
		.min_version = XSFS_VERSION,
		.max_version = XSFS_VERSION,
		.max_frame = 1024 * 1024 + 4096,
		.max_io = 1024 * 1024,
		.credits = 64,
	};
	struct xsfs_hello_reply r;
	struct xsfs_request req;
	struct xsfs_buf b;
	size_t len;
	void *body;
	int err;

	xsfs_put_hello(xsfs_request_init(&req), &hello);
	err = xsfs_call(s, XSFS_OP_HELLO, &req, &body, &len);
	if (err == -EIO) {
		/* TLS 1.3 servers refuse a client certificate after the handshake completes. */
		errorfc(fc, "the server closed the connection after the TLS handshake; it may not accept this client's certificate");
		return err;
	}
	if (err) {
		errorfc(fc, "the server refused HELLO (%d)", err);
		return err;
	}
	xsfs_buf_init(&b, body, len);
	xsfs_get_hello_reply(&b, &r);
	kvfree(body);
	if (b.bad || r.version != XSFS_VERSION || r.max_frame < XSFS_MIN_FRAME ||
	    r.max_frame > hello.max_frame || r.max_io == 0 || r.max_io > hello.max_io ||
	    r.credits == 0 || r.credits > hello.credits) {
		errorfc(fc, "the server's HELLO reply is not one this module can use");
		return -EPROTO;
	}
	WRITE_ONCE(s->max_frame, r.max_frame);
	s->max_io = r.max_io;
	/* One credit was given for HELLO; the server grants the rest. */
	while (--r.credits)
		up(&s->credits);
	return 0;
}

int xsfs_session_open(struct fs_context *fc, const struct xsfs_mount_opts *opts,
		      struct xsfs_session **out)
{
	struct sockaddr_storage ss;
	struct xsfs_session *s;
	struct socket *sock;
	int len, err;

	err = xsfs_parse_addr(opts->addr, opts->port, &ss, &len);
	if (err)
		return invalfc(fc, "\"%s\" is not an IP address; give one with addr=", opts->addr);

	s = kzalloc(sizeof(*s), GFP_KERNEL);
	if (!s)
		return -ENOMEM;
	mutex_init(&s->send_lock);
	spin_lock_init(&s->lock);
	INIT_LIST_HEAD(&s->pending);
	sema_init(&s->credits, 1);
	s->timeout = opts->timeo * HZ;
	s->max_frame = XSFS_MIN_FRAME;
	s->label = kasprintf(GFP_KERNEL, "%s:/%s", opts->host, opts->export);
	if (!s->label) {
		kfree(s);
		return -ENOMEM;
	}

	err = sock_create_kern(fc->net_ns, ss.ss_family, SOCK_STREAM, IPPROTO_TCP, &sock);
	if (err)
		goto free;
	/* The handshake upcall gives the agent a descriptor, so the socket needs a file. */
	s->file = sock_alloc_file(sock, 0, NULL);
	if (IS_ERR(s->file)) {
		err = PTR_ERR(s->file);
		s->file = NULL;
		goto free;
	}
	s->sock = sock;
	sock->sk->sk_sndtimeo = s->timeout;
	sock->sk->sk_rcvtimeo = MAX_SCHEDULE_TIMEOUT;

	err = kernel_connect(sock, (void *)&ss, len, 0);
	if (err) {
		errorfc(fc, "cannot connect to %s port %u (%d)", opts->addr, opts->port, err);
		goto free;
	}
	err = xsfs_tls_handshake(fc, s, opts->servername);
	if (err)
		goto free;
	/* The agent may have left its own timeouts on the socket. */
	sock->sk->sk_sndtimeo = s->timeout;
	sock->sk->sk_rcvtimeo = MAX_SCHEDULE_TIMEOUT;

	s->receiver = kthread_run(xsfs_receiver, s, "xsfs-rcv");
	if (IS_ERR(s->receiver)) {
		err = PTR_ERR(s->receiver);
		s->receiver = NULL;
		goto free;
	}
	err = xsfs_hello(fc, s);
	if (err)
		goto free;
	*out = s;
	return 0;
free:
	xsfs_session_close(s);
	return err;
}

void xsfs_session_close(struct xsfs_session *s)
{
	if (!s)
		return;
	xsfs_session_kill(s, -ESHUTDOWN);
	if (s->sock)
		kernel_sock_shutdown(s->sock, SHUT_RDWR);
	if (s->receiver)
		kthread_stop(s->receiver);
	if (s->file)
		fput(s->file);
	kfree(s->label);
	kfree(s);
}
