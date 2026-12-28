/*
 * A small tape drive in memory, behind any descriptor of /dev/null. It keeps
 * its tape and its position between opens, as /dev/nst0 does. Loaded with
 * LD_PRELOAD into the child process of tests/tape.rs only.
 *
 * TAPE_FIXED_BLOCK: the drive's fixed block size. TAPE_CAPACITY: in records.
 */
#define _GNU_SOURCE
#include <errno.h>
#include <stdarg.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mtio.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/sysmacros.h>
#include <unistd.h>

#define ITEMS 256
#define MARK ((size_t)-1)

/* The tape: records and filemarks, in order. */
static struct { size_t size; char *data; } tape[ITEMS];
static int items, at, unfinished;
/* As in the kernel's st.c: MTEOM leaves the block number unknown up to the next
 * filemark, and the status says "end of data" up to the next operation. */
static int end_of_data, block_unknown;

static int is_drive(int fd) {
    struct stat st;
    return fd > 2 && fstat(fd, &st) == 0 && S_ISCHR(st.st_mode)
        && major(st.st_rdev) == 1 && minor(st.st_rdev) == 3;
}

static long setting(const char *name) {
    const char *text = getenv(name);
    return text ? atol(text) : 0;
}

static int put(const void *data, size_t size) {
    if (at == ITEMS)
        abort();
    tape[at].size = size;
    tape[at].data = NULL;
    if (size != MARK) {
        tape[at].data = malloc(size);
        memcpy(tape[at].data, data, size);
    }
    items = ++at; /* Whatever came after is gone. */
    end_of_data = 0;
    if (size == MARK)
        block_unknown = 0;
    return 0;
}

int ioctl(int fd, unsigned long request, ...) {
    va_list args;
    va_start(args, request);
    void *argument = va_arg(args, void *);
    va_end(args);
    if ((request != MTIOCGET && request != MTIOCTOP) || !is_drive(fd))
        return syscall(SYS_ioctl, fd, request, argument);
    if (request == MTIOCGET) {
        struct mtget status = {0};
        for (int i = 0; i < at; i++) {
            if (tape[i].size == MARK) {
                status.mt_fileno++;
                status.mt_blkno = 0;
            } else {
                status.mt_blkno++;
            }
        }
        if (block_unknown)
            status.mt_blkno = -1;
        if (end_of_data)
            status.mt_gstat = GMT_EOD(0xffffffff);
        status.mt_dsreg = setting("TAPE_FIXED_BLOCK") << MT_ST_BLKSIZE_SHIFT;
        /* The density lies above the block size. */
        status.mt_dsreg |= 0x58L << MT_ST_DENSITY_SHIFT;
        memcpy(argument, &status, sizeof(status));
        return 0;
    }
    const struct mtop *op = argument;
    unfinished = 0;
    if (op->mt_op != MTWEOF)
        end_of_data = block_unknown = op->mt_op == MTEOM;
    switch (op->mt_op) {
    case MTREW:
        at = 0;
        return 0;
    case MTEOM:
        at = items;
        return 0;
    case MTWEOF:
        return put(NULL, MARK);
    case MTFSF:
        for (int left = op->mt_count; left > 0; at++) {
            if (at == items) {
                errno = EIO;
                return -1;
            }
            left -= tape[at].size == MARK;
        }
        return 0;
    }
    errno = EINVAL;
    return -1;
}

ssize_t read(int fd, void *data, size_t size) {
    if (!is_drive(fd))
        return syscall(SYS_read, fd, data, size);
    if (at == items) {
        errno = EIO;
        return -1;
    }
    if (tape[at].size == MARK) {
        at++;
        return 0;
    }
    if (tape[at].size > size) {
        errno = ENOMEM;
        return -1;
    }
    memcpy(data, tape[at].data, tape[at].size);
    return tape[at++].size;
}

ssize_t write(int fd, const void *data, size_t size) {
    if (!is_drive(fd))
        return syscall(SYS_write, fd, data, size);
    long block = setting("TAPE_FIXED_BLOCK"), capacity = setting("TAPE_CAPACITY");
    if (block && size % block) {
        errno = EINVAL;
        return -1;
    }
    if (capacity && at >= capacity) {
        errno = ENOSPC;
        return -1;
    }
    put(data, size);
    unfinished = 1;
    return size;
}

int close(int fd) {
    if (is_drive(fd)) {
        /* The driver ends a file whose last operation was a write. */
        if (unfinished)
            put(NULL, MARK);
        unfinished = 0;
        syscall(SYS_close, fd);
        if (getenv("TAPE_CLOSE_ERROR")) {
            errno = EIO;
            return -1;
        }
        return 0;
    }
    return syscall(SYS_close, fd);
}
