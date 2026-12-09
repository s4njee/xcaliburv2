# Spike E0.2: 7-Zip and unrar as fallbacks — results

plan-extract.md §11 E0, §3.3. Run 2026-12-01 with 7-Zip 26.06 (`7zip` package, `/usr/bin/7z`)
and UNRAR 7.30 (`unrar` package), on the E0.1 corpus and a real RAR4 archive (read only;
extracted into a scratch folder).

**Verdict: 7-Zip is the fallback, for encrypted 7z, encrypted RAR and Deflate64 zips; unrar is
second choice for RAR when 7-Zip is missing.**

## 7-Zip

- **Password without argv:** `7z x` with no `-p` reads the password from **stdin when stdin is a
  pipe** — `printf 'pw\n' | 7z x …` extracted the encrypted-headers 7z. So the password never
  appears in `/proc/<pid>/cmdline`.
- **Wrong password:** exit code 2, "Wrong password" errors per member on stderr.
- **No password and stdin closed:** "Break signaled", exit 255 — it doesn't hang.
- **Verbose output:** `-bb1` prints `- path` per extracted member (the console's `tool`
  lines); `-bso1 -bse2` splits normal output and errors; `-bsp1` prints a percentage (with
  backspaces) that the dialog can parse for progress.
- **Reads what libarchive can't:** encrypted 7z (contents and headers) and Deflate64 zip both
  extracted correctly.

Command shape: `7z x -y -bb1 -bso1 -bse2 -bsp1 -o<staging> -- <archive>`, password on stdin.

## unrar

- Extracts RAR4 correctly: the real `PSX 1.3.rar` produced a tree byte-identical to 7-Zip's.
- Output: `Extracting  <path>  OK` per member, with a `NN%` counter drawn with backspaces.
- `-p-` means "never ask"; with stdin closed it doesn't hang.
- **Not verified:** how unrar reads a password without a terminal (no encrypted RAR could be
  made without the proprietary `rar`). It may insist on a tty; the plan's pty route stays the
  option, tested when a sample exists. Until then unrar is used only for unencrypted RAR when
  7-Zip is absent.

## Decisions

1. Fallback order: **7-Zip**, then **unrar** (RAR only, unencrypted until verified).
2. Tools extract into the job's staging folder only; xx-ops validates the staged tree (§6)
   before publishing.
3. Password on stdin; detection of "needs a password" comes from libarchive first (it reports
   encryption before the fallback runs).
