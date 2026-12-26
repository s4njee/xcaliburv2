# xdu: find what fills a disk

**Without a terminal, `xdu` can only write a scan to a file.** To list the largest folders yourself, `du` is
shorter:

```sh
du -xk DIR | sort -rn | head -n 20
```

Use `xdu` when a person will browse the result, or when you want sizes as JSON.

- **Like:** ncdu, with the same file format. Several threads read the disk.
- **Changes:** with `-o`, only the file you name. In its browser a person can delete.
- **Needs:** a terminal, unless you use `-o`. For another machine, `xdu` there too.
- **Can wait for input:** in a terminal, yes. It opens a browser and stays there.
- **Don't use it when** you want the answer yourself. Use `du`.

## Most common commands

```console
$ xdu project # exits 2
xdu: browsing needs a terminal; use -o FILE (or -o -) to write the scan
$ xdu -o scan.json project
$ xdu -o - project | grep -c '"name":"main.rs"'
1
```

```sh
xdu -o scan.json alpha:/srv                       # scan another machine
xdu --exclude node_modules --exclude '*.iso' -o scan.json ~
xdu --cross-filesystems -o scan.json /            # the disks mounted below it too
xdu --read-only -f scan.json                      # for a person: browse a scan
```

## The scan

It is one JSON array: `[1, 2, INFO, TREE]`. A folder is an array, whose first item describes the folder and whose other
items are what is in it. A file is an object.

- `asize` is the length in bytes and `dsize` the space on disk. Either is left out when it is 0.
- A folder's numbers are its own, without its contents. Add up what is in it.
- `ino` and `nlink` mark a file with several names. Count it once.
- `read_error` marks a folder that couldn't be read, and `excluded` one that was skipped.

This adds it up, and prints the largest folders:

```console
$ cat > sizes.py <<'END'
> import json, sys
> found, seen = [], set()
> def size(item, path):
>     first = item[0] if isinstance(item, list) else item
>     path = path + "/" + first["name"] if path else first["name"]
>     if first.get("nlink", 1) > 1:
>         if first["ino"] in seen:
>             return 0
>         seen.add(first["ino"])
>     total = first.get("dsize", 0)
>     if isinstance(item, list):
>         total += sum(size(child, path) for child in item[1:])
>         found.append((total, path))
>     return total
> size(json.load(sys.stdin)[3], "")
> for total, path in sorted(found, reverse=True)[:20]:
>     print(total, path)
> END
$ xdu -o - project | python3 sizes.py
... /work/project
... /work/project/src
```

## What you need to know

- **`-o` replaces an existing file without asking.** The old file stays until the new one is complete.
- It stays on one filesystem, unless you add `--cross-filesystems`.
- Sizes are space on disk, so a sparse or compressed file counts for less than its length.
- Deleting files isn't possible from the command line. In the browser, `d` moves to the Trash and `D` deletes.
  When you start it for a person who only wants to look, add `--read-only`.
- What takes space may be a snapshot, or a deleted file that a program still has open. A scan can't show those.

## Reading the result

| Code | Meaning |
|---|---|
| 0 | Everything was read |
| 1 | The scan was written, but some folders couldn't be read. stderr names them |
| 2 | Wrong command, or no terminal and no `-o` |
| 20 | Interrupted |
| 66 | No such folder |
| 69 | The other machine can't be reached |

After exit 1 the sizes are too small. Say so when you report them.

Before you delete anything that a scan found, ask the person. Large isn't the same as unneeded.

More: `man xdu`.
