// SPDX-License-Identifier: GPL-2.0
/*
 * xsfs: a native client for exports served by xsfs-server (xs/xs-kernel.md, gate 1).
 *
 *   mount -t xsfs [-o servername=NAME,addr=IP,port=N,timeo=S] host:/export DIR
 *
 * Each mount opens its own TLS session (session.c), mounts the named export, and shows it
 * read-only (inode.c). The kernel cannot resolve names, so `host` must be an IP address
 * unless addr= gives one; servername= is the name the server's certificate must carry
 * and defaults to host.
 */
#include <linux/fs.h>
#include <linux/fs_context.h>
#include <linux/fs_parser.h>
#include <linux/module.h>
#include <linux/slab.h>
#include <linux/string.h>

#include "xsfs.h"

enum { Opt_servername, Opt_addr, Opt_port, Opt_timeo };

static const struct fs_parameter_spec xsfs_param_specs[] = {
	fsparam_string("servername", Opt_servername),
	fsparam_string("addr", Opt_addr),
	fsparam_u32("port", Opt_port),
	fsparam_u32("timeo", Opt_timeo),
	{}
};

static void xsfs_free_opts(struct xsfs_mount_opts *o)
{
	if (!o)
		return;
	kfree(o->host);
	kfree(o->export);
	kfree(o->servername);
	kfree(o->addr);
	kfree(o);
}

static int xsfs_parse_param(struct fs_context *fc, struct fs_parameter *param)
{
	struct xsfs_mount_opts *o = fc->fs_private;
	struct fs_parse_result result;
	int opt;

	opt = fs_parse(fc, xsfs_param_specs, param, &result);
	if (opt < 0)
		return opt;
	switch (opt) {
	case Opt_servername:
		kfree(o->servername);
		o->servername = param->string;
		param->string = NULL;
		break;
	case Opt_addr:
		kfree(o->addr);
		o->addr = param->string;
		param->string = NULL;
		break;
	case Opt_port:
		if (result.uint_32 == 0 || result.uint_32 > 65535)
			return invalfc(fc, "port must be 1 to 65535");
		o->port = result.uint_32;
		break;
	case Opt_timeo:
		if (result.uint_32 == 0 || result.uint_32 > 3600)
			return invalfc(fc, "timeo must be 1 to 3600 seconds");
		o->timeo = result.uint_32;
		break;
	}
	return 0;
}

/* `host:/export`: a host before the last colon, then a slash and one export name. */
static int xsfs_parse_source(struct fs_context *fc, struct xsfs_mount_opts *o)
{
	const char *source = fc->source;
	const char *colon;

	if (!source)
		return invalfc(fc, "a source of the form host:/export is required");
	colon = strrchr(source, ':');
	if (!colon || colon == source || colon[1] != '/' || colon[2] == '\0' ||
	    strchr(colon + 2, '/'))
		return invalfc(fc, "source must be host:/export, not \"%s\"", source);
	o->host = kstrndup(source, colon - source, GFP_KERNEL);
	o->export = kstrdup(colon + 2, GFP_KERNEL);
	if (!o->servername)
		o->servername = kstrdup(o->host, GFP_KERNEL);
	if (!o->addr)
		o->addr = kstrdup(o->host, GFP_KERNEL);
	if (!o->host || !o->export || !o->servername || !o->addr)
		return -ENOMEM;
	return 0;
}

/* MOUNT: the export's root handle and attributes. */
static int xsfs_mount_export(struct fs_context *fc, struct xsfs_session *s, const char *name,
			     struct xsfs_handle *root, struct xsfs_attr *attr)
{
	struct xsfs_request req;
	struct xsfs_buf b;
	size_t len;
	void *body;
	int err;

	if (strlen(name) > XSFS_NAME_MAX)
		return invalfc(fc, "the export name is too long");
	xsfs_put_string(xsfs_request_init(&req), name, strlen(name));
	err = xsfs_call(s, XSFS_OP_MOUNT, &req, &body, &len);
	if (err == -ENOENT) {
		errorfc(fc, "the server has no export \"%s\"", name);
		return err;
	}
	if (err == -EACCES) {
		errorfc(fc, "this client may not mount \"%s\"", name);
		return err;
	}
	if (err) {
		errorfc(fc, "MOUNT %s failed (%d)", name, err);
		return err;
	}
	xsfs_buf_init(&b, body, len);
	xsfs_skip(&b, 16); /* the export's UUID */
	xsfs_get_handle(&b, root);
	xsfs_get_attr(&b, attr);
	kvfree(body);
	if (b.bad || (attr->mode & S_IFMT) != S_IFDIR) {
		errorfc(fc, "the server's MOUNT reply is not a directory");
		return -EPROTO;
	}
	return 0;
}

static int xsfs_fill_super(struct super_block *sb, struct fs_context *fc)
{
	struct xsfs_mount_opts *o = fc->fs_private;
	struct xsfs_sb_info *sbi;
	struct xsfs_attr attr;
	struct inode *root;
	int err;

	err = xsfs_parse_source(fc, o);
	if (err)
		return err;
	sbi = kzalloc(sizeof(*sbi), GFP_KERNEL);
	if (!sbi)
		return -ENOMEM;
	sb->s_fs_info = sbi; /* xsfs_kill_sb frees it, and the session, on any failure */
	sb->s_magic = XSFS_SUPER_MAGIC;
	sb->s_op = &xsfs_super_ops;
	sb->s_blocksize = PAGE_SIZE;
	sb->s_blocksize_bits = PAGE_SHIFT;
	sb->s_maxbytes = MAX_LFS_FILESIZE;
	sb->s_time_gran = 1;
	sb->s_flags |= SB_RDONLY | SB_NOSEC;

	err = xsfs_session_open(fc, o, &sbi->session);
	if (err)
		return err;
	err = xsfs_mount_export(fc, sbi->session, o->export, &sbi->root, &attr);
	if (err)
		return err;
	root = xsfs_iget(sb, &sbi->root, &attr);
	if (IS_ERR(root))
		return PTR_ERR(root);
	sb->s_root = d_make_root(root);
	if (!sb->s_root)
		return -ENOMEM;
	pr_info("xsfs: mounted %s:/%s (TLS to %s, server name %s)\n", o->host, o->export, o->addr,
		o->servername);
	return 0;
}

static int xsfs_get_tree(struct fs_context *fc)
{
	return get_tree_nodev(fc, xsfs_fill_super);
}

static void xsfs_free_fc(struct fs_context *fc)
{
	xsfs_free_opts(fc->fs_private);
}

static const struct fs_context_operations xsfs_context_ops = {
	.parse_param = xsfs_parse_param,
	.get_tree = xsfs_get_tree,
	.free = xsfs_free_fc,
};

static int xsfs_init_fs_context(struct fs_context *fc)
{
	struct xsfs_mount_opts *o = kzalloc(sizeof(*o), GFP_KERNEL);

	if (!o)
		return -ENOMEM;
	o->port = XSFS_PORT;
	o->timeo = 30;
	fc->fs_private = o;
	fc->ops = &xsfs_context_ops;
	fc->sb_flags |= SB_RDONLY; /* gates 1 and 2 are read-only */
	return 0;
}

static void xsfs_kill_sb(struct super_block *sb)
{
	struct xsfs_sb_info *sbi = sb->s_fs_info;

	kill_anon_super(sb);
	if (sbi) {
		xsfs_session_close(sbi->session);
		kfree(sbi);
	}
}

static struct file_system_type xsfs_type = {
	.owner = THIS_MODULE,
	.name = "xsfs",
	.init_fs_context = xsfs_init_fs_context,
	.parameters = xsfs_param_specs,
	.kill_sb = xsfs_kill_sb,
};

static int __init xsfs_init(void)
{
	int err = xsfs_init_inodecache();

	if (err)
		return err;
	err = register_filesystem(&xsfs_type);
	if (err)
		xsfs_destroy_inodecache();
	return err;
}

static void __exit xsfs_exit(void)
{
	unregister_filesystem(&xsfs_type);
	xsfs_destroy_inodecache();
}

module_init(xsfs_init);
module_exit(xsfs_exit);

MODULE_ALIAS_FS("xsfs");
MODULE_DESCRIPTION("xsfs: native client for xsfs-server exports, over TLS");
MODULE_LICENSE("GPL");
