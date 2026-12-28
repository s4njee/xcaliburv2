// SPDX-License-Identifier: GPL-2.0
/*
 * xsfs inodes, directories and files: the VFS side of the draft-1 protocol.
 *
 * An inode is found by its server handle. Attributes are fetched again on stat and on open;
 * a file's cached pages are dropped on open when the server's change value moved. Reads go
 * through the page cache, one READ per page. Gate 1 is read-only: there are no writes,
 * symlink targets (READLINK is gate 2), or dentry revalidation yet.
 */
#include <linux/fs.h>
#include <linux/highmem.h>
#include <linux/jhash.h>
#include <linux/mm.h>
#include <linux/pagemap.h>
#include <linux/slab.h>
#include <linux/statfs.h>
#include <linux/version.h>

#include "xsfs.h"

/* Linux 7.4 made the idmap that getattr and its helpers take const. */
#if LINUX_VERSION_CODE >= KERNEL_VERSION(7, 4, 0)
typedef const struct mnt_idmap xsfs_idmap;
#else
typedef struct mnt_idmap xsfs_idmap;
#endif

static struct kmem_cache *xsfs_inode_cachep;

static const struct inode_operations xsfs_dir_iops;
static const struct inode_operations xsfs_file_iops;
static const struct inode_operations xsfs_symlink_iops;
static const struct file_operations xsfs_dir_fops;
static const struct file_operations xsfs_file_fops;
static const struct address_space_operations xsfs_aops;

static void xsfs_apply_attr(struct inode *inode, const struct xsfs_attr *a)
{
	inode->i_mode = a->mode;
	set_nlink(inode, a->nlink);
	inode->i_uid = make_kuid(&init_user_ns, a->uid);
	inode->i_gid = make_kgid(&init_user_ns, a->gid);
	i_size_write(inode, a->size);
	inode->i_blocks = a->blocks;
	inode_set_atime(inode, a->atime_sec, a->atime_nsec);
	inode_set_mtime(inode, a->mtime_sec, a->mtime_nsec);
	inode_set_ctime(inode, a->ctime_sec, a->ctime_nsec);
	XSFS_I(inode)->change = a->change;
}

static int xsfs_test(struct inode *inode, void *data)
{
	return !memcmp(XSFS_I(inode)->handle.b, data, XSFS_HANDLE_LEN);
}

static int xsfs_set(struct inode *inode, void *data)
{
	memcpy(XSFS_I(inode)->handle.b, data, XSFS_HANDLE_LEN);
	return 0;
}

struct inode *xsfs_iget(struct super_block *sb, const struct xsfs_handle *h,
			const struct xsfs_attr *a)
{
	unsigned long hash = jhash(h->b, XSFS_HANDLE_LEN, 0);
	struct inode *inode;

	inode = iget5_locked(sb, hash, xsfs_test, xsfs_set, (void *)h->b);
	if (!inode)
		return ERR_PTR(-ENOMEM);
	if (!(inode_state_read_once(inode) & I_NEW)) {
		/* A file replaced by one of another type has a new handle, so this holds. */
		if ((inode->i_mode & S_IFMT) == (a->mode & S_IFMT))
			xsfs_apply_attr(inode, a);
		return inode;
	}
	inode->i_ino = a->ino;
	xsfs_apply_attr(inode, a);
	XSFS_I(inode)->data_change = a->change;
	switch (a->mode & S_IFMT) {
	case S_IFDIR:
		inode->i_op = &xsfs_dir_iops;
		inode->i_fop = &xsfs_dir_fops;
		break;
	case S_IFREG:
		inode->i_op = &xsfs_file_iops;
		inode->i_fop = &xsfs_file_fops;
		inode->i_mapping->a_ops = &xsfs_aops;
		break;
	case S_IFLNK:
		inode->i_op = &xsfs_symlink_iops;
		break;
	default:
		inode->i_op = &xsfs_file_iops;
		init_special_inode(inode, inode->i_mode, MKDEV(a->rdev_major, a->rdev_minor));
		break;
	}
	unlock_new_inode(inode);
	return inode;
}

/* GETATTR: the server's attributes, applied to the inode. */
static int xsfs_refresh(struct inode *inode)
{
	struct xsfs_request req;
	struct xsfs_attr a;
	struct xsfs_buf b;
	size_t len;
	void *body;
	int err;

	xsfs_put_handle(xsfs_request_init(&req), &XSFS_I(inode)->handle);
	err = xsfs_call(XSFS_S(inode->i_sb), XSFS_OP_GETATTR, &req, &body, &len);
	if (err)
		return err;
	xsfs_buf_init(&b, body, len);
	xsfs_get_attr(&b, &a);
	kvfree(body);
	if (b.bad)
		return -EPROTO;
	if ((inode->i_mode & S_IFMT) != (a.mode & S_IFMT))
		return -ESTALE;
	xsfs_apply_attr(inode, &a);
	return 0;
}

static int xsfs_getattr(xsfs_idmap *idmap, const struct path *path, struct kstat *stat,
			u32 request_mask, unsigned int flags)
{
	struct inode *inode = d_inode(path->dentry);

	if (!(flags & AT_STATX_DONT_SYNC)) {
		int err = xsfs_refresh(inode);

		if (err)
			return err;
	}
	generic_fillattr(idmap, request_mask, inode, stat);
	return 0;
}

static struct dentry *xsfs_lookup(struct inode *dir, struct dentry *dentry, unsigned int flags)
{
	struct xsfs_request req;
	struct xsfs_buf *w, b;
	struct xsfs_handle h;
	struct xsfs_attr a;
	struct inode *inode = NULL;
	size_t len;
	void *body;
	int err;

	if (dentry->d_name.len > XSFS_NAME_MAX)
		return ERR_PTR(-ENAMETOOLONG);
	w = xsfs_request_init(&req);
	xsfs_put_handle(w, &XSFS_I(dir)->handle);
	xsfs_put_string(w, dentry->d_name.name, dentry->d_name.len);
	err = xsfs_call(XSFS_S(dir->i_sb), XSFS_OP_LOOKUP, &req, &body, &len);
	if (err && err != -ENOENT)
		return ERR_PTR(err);
	if (!err) {
		xsfs_buf_init(&b, body, len);
		xsfs_get_handle(&b, &h);
		xsfs_get_attr(&b, &a);
		kvfree(body);
		if (b.bad)
			return ERR_PTR(-EPROTO);
		inode = xsfs_iget(dir->i_sb, &h, &a);
		if (IS_ERR(inode))
			return ERR_CAST(inode);
	}
	return d_splice_alias(inode, dentry);
}

static unsigned char xsfs_dt(u8 type)
{
	switch (type) {
	case XSFS_DT_REG: return DT_REG;
	case XSFS_DT_DIR: return DT_DIR;
	case XSFS_DT_LNK: return DT_LNK;
	case XSFS_DT_CHR: return DT_CHR;
	case XSFS_DT_BLK: return DT_BLK;
	case XSFS_DT_FIFO: return DT_FIFO;
	case XSFS_DT_SOCK: return DT_SOCK;
	default: return DT_UNKNOWN;
	}
}

/* A directory's open file keeps the verifier its pages were listed under. */
struct xsfs_dir_file {
	u64 verifier;
};

static int xsfs_dir_open(struct inode *inode, struct file *file)
{
	file->private_data = kzalloc(sizeof(struct xsfs_dir_file), GFP_KERNEL);
	return file->private_data ? 0 : -ENOMEM;
}

static int xsfs_dir_release(struct inode *inode, struct file *file)
{
	kfree(file->private_data);
	return 0;
}

/*
 * Positions 0 and 1 are `.` and `..`; position 2 + c resumes at the server's cookie c.
 */
static int xsfs_readdir(struct file *file, struct dir_context *ctx)
{
	struct inode *inode = file_inode(file);
	struct xsfs_session *s = XSFS_S(inode->i_sb);
	struct xsfs_dir_file *df = file->private_data;
	u32 max_bytes = min_t(u32, s->max_frame - XSFS_HDR_LEN - 16, 64 * 1024);

	if (!dir_emit_dots(file, ctx))
		return 0;
	for (;;) {
		u64 cookie = ctx->pos - 2;
		struct xsfs_request req;
		struct xsfs_buf *w, b;
		u32 count, i;
		bool eof;
		size_t len;
		void *body;
		int err;

		if (cookie == 0)
			df->verifier = 0;
		w = xsfs_request_init(&req);
		xsfs_put_handle(w, &XSFS_I(inode)->handle);
		xsfs_put_u64(w, cookie);
		xsfs_put_u64(w, df->verifier);
		xsfs_put_u32(w, max_bytes);
		xsfs_put_u32(w, 0);
		err = xsfs_call(s, XSFS_OP_READDIR, &req, &body, &len);
		if (err == -EBADCOOKIE) {
			pr_warn_ratelimited("xsfs: %s: directory changed while it was listed\n",
					    s->label);
			return -EIO;
		}
		if (err)
			return err;
		xsfs_buf_init(&b, body, len);
		df->verifier = xsfs_get_u64(&b);
		count = xsfs_get_u32(&b);
		eof = xsfs_get_u8(&b);
		xsfs_skip(&b, 3);
		for (i = 0; i < count && !b.bad; i++) {
			struct xsfs_dirent d;

			xsfs_get_dirent(&b, &d);
			if (b.bad || d.name_len == 0 || d.name_len > XSFS_NAME_MAX ||
			    memchr(d.name, '/', d.name_len) || memchr(d.name, '\0', d.name_len) ||
			    d.next <= cookie) {
				b.bad = true;
				break;
			}
			if (!dir_emit(ctx, d.name, d.name_len, d.ino, xsfs_dt(d.type))) {
				kvfree(body);
				return 0;
			}
			cookie = d.next;
			ctx->pos = 2 + d.next;
		}
		kvfree(body);
		if (b.bad || (count == 0 && !eof))
			return -EPROTO;
		if (eof)
			return 0;
	}
}

static int xsfs_file_open(struct inode *inode, struct file *file)
{
	struct xsfs_inode *xi = XSFS_I(inode);
	int err;

	/* Close-to-open: a file opened after another client's change sees the change. */
	err = xsfs_refresh(inode);
	if (err)
		return err;
	if (xi->change != xi->data_change) {
		invalidate_inode_pages2(inode->i_mapping);
		xi->data_change = xi->change;
	}
	return generic_file_open(inode, file);
}

static int xsfs_read_folio(struct file *file, struct folio *folio)
{
	struct inode *inode = folio->mapping->host;
	struct xsfs_session *s = XSFS_S(inode->i_sb);
	loff_t pos = folio_pos(folio);
	size_t size = folio_size(folio), filled = 0;
	u8 *kaddr = kmap_local_folio(folio, 0);
	int err = 0;

	while (filled < size) {
		u32 want = min_t(size_t, size - filled, s->max_io);
		struct xsfs_request req;
		struct xsfs_buf *w, b;
		const u8 *data;
		u32 count;
		bool eof;
		size_t len;
		void *body;

		w = xsfs_request_init(&req);
		xsfs_put_handle(w, &XSFS_I(inode)->handle);
		xsfs_put_u64(w, pos + filled);
		xsfs_put_u32(w, want);
		xsfs_put_u32(w, 0);
		err = xsfs_call(s, XSFS_OP_READ, &req, &body, &len);
		if (err)
			break;
		xsfs_buf_init(&b, body, len);
		count = xsfs_get_u32(&b);
		eof = xsfs_get_u8(&b);
		xsfs_skip(&b, 3);
		data = xsfs_take(&b, count);
		if (b.bad || count > want || b.pos != len) {
			kvfree(body);
			err = -EPROTO;
			break;
		}
		memcpy(kaddr + filled, data, count);
		kvfree(body);
		filled += count;
		if (eof || count == 0)
			break;
	}
	if (!err && filled < size)
		memset(kaddr + filled, 0, size - filled);
	kunmap_local(kaddr);
	folio_end_read(folio, err == 0);
	return err;
}

static const char *xsfs_get_link(struct dentry *dentry, struct inode *inode,
				 struct delayed_call *done)
{
	return ERR_PTR(-EOPNOTSUPP); /* READLINK comes with gate 2 */
}

static int xsfs_statfs(struct dentry *dentry, struct kstatfs *buf)
{
	struct super_block *sb = dentry->d_sb;
	struct xsfs_sb_info *sbi = sb->s_fs_info;
	struct xsfs_request req;
	struct xsfs_statfs st;
	struct xsfs_buf b;
	size_t len;
	void *body;
	int err;

	xsfs_put_handle(xsfs_request_init(&req), &sbi->root);
	err = xsfs_call(sbi->session, XSFS_OP_STATFS, &req, &body, &len);
	if (err)
		return err;
	xsfs_buf_init(&b, body, len);
	xsfs_get_statfs(&b, &st);
	kvfree(body);
	if (b.bad)
		return -EPROTO;
	buf->f_type = XSFS_SUPER_MAGIC;
	buf->f_bsize = st.bsize;
	buf->f_frsize = st.bsize;
	buf->f_blocks = st.blocks;
	buf->f_bfree = st.bfree;
	buf->f_bavail = st.bavail;
	buf->f_files = st.files;
	buf->f_ffree = st.ffree;
	buf->f_namelen = st.namemax;
	return 0;
}

static struct inode *xsfs_alloc_inode(struct super_block *sb)
{
	struct xsfs_inode *xi = alloc_inode_sb(sb, xsfs_inode_cachep, GFP_KERNEL);

	return xi ? &xi->vfs : NULL;
}

static void xsfs_free_inode(struct inode *inode)
{
	kmem_cache_free(xsfs_inode_cachep, XSFS_I(inode));
}

static void xsfs_inode_init_once(void *p)
{
	struct xsfs_inode *xi = p;

	inode_init_once(&xi->vfs);
}

int xsfs_init_inodecache(void)
{
	xsfs_inode_cachep = kmem_cache_create("xsfs_inode_cache", sizeof(struct xsfs_inode), 0,
					      SLAB_RECLAIM_ACCOUNT | SLAB_ACCOUNT,
					      xsfs_inode_init_once);
	return xsfs_inode_cachep ? 0 : -ENOMEM;
}

void xsfs_destroy_inodecache(void)
{
	rcu_barrier(); /* free_inode runs after an RCU grace period */
	kmem_cache_destroy(xsfs_inode_cachep);
}

const struct super_operations xsfs_super_ops = {
	.alloc_inode = xsfs_alloc_inode,
	.free_inode = xsfs_free_inode,
	.statfs = xsfs_statfs,
};

static const struct inode_operations xsfs_dir_iops = {
	.lookup = xsfs_lookup,
	.getattr = xsfs_getattr,
};

static const struct inode_operations xsfs_file_iops = {
	.getattr = xsfs_getattr,
};

static const struct inode_operations xsfs_symlink_iops = {
	.get_link = xsfs_get_link,
	.getattr = xsfs_getattr,
};

static const struct file_operations xsfs_dir_fops = {
	.open = xsfs_dir_open,
	.release = xsfs_dir_release,
	.iterate_shared = xsfs_readdir,
	.read = generic_read_dir,
	.llseek = default_llseek,
};

static const struct file_operations xsfs_file_fops = {
	.open = xsfs_file_open,
	.llseek = generic_file_llseek,
	.read_iter = generic_file_read_iter,
	.mmap_prepare = generic_file_readonly_mmap_prepare,
	.splice_read = filemap_splice_read,
};

static const struct address_space_operations xsfs_aops = {
	.read_folio = xsfs_read_folio,
};
