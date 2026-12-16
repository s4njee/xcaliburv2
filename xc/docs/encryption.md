# Encryption

> **Preview.** Encryption in xc has had no outside review (CR1.5). The file format is stock
> [age](https://age-encryption.org/v1), so anything xc writes can be opened without xc, but
> don't rely on xc alone for secrets that matter until the review is done.

This page says what each kind of protection in xc covers and what it doesn't. It also names each
algorithm, its standard and the library that provides it, and how to open each kind of archive
without xc.

## In short

| You want | Use | Who can open it |
| --- | --- | --- |
| An archive only you, or people you name, can read | `xc create a.tar.zst.age DIR -r age1pq1…` | Holders of the matching identity, with xc or `age -d` |
| An archive opened with a passphrase | `xc create a.tar.zst.age DIR` (asks twice) | Anyone with the passphrase, with xc or `age -d` |
| A ZIP for someone without xc or age | `xc create a.zip DIR --encrypt aes` | Anyone with the password, with 7-Zip, WinZip or macOS Archive Utility |
| Proof of who made an archive | `xc create a.tar.zst DIR --sign NAME` | Anyone; checks with `minisign -V` or `xc verify` |

Encryption hides contents and signing proves origin. They are separate today: an encrypted archive
can't be signed yet (MF5.3).

## Archives inside age

A name ending in `.age` puts the whole archive inside an age file. For standard output, use
`--encrypt age` with `--format`. The archive inside is a tar, as the name minus `.age` says
(`.tar`, `.tar.zst`, `.tar.gz` and the others). xc reads any age file whatever its name. Every
reading command takes it: `list`, `info`, `cat`, `view`, `extract` and `test`.

```sh
age-keygen -o ~/.config/xc/me.key                 # or xc key new, once PQ3.1 lands
xc create backup.tar.zst.age project/ -r "$(age-keygen -y ~/.config/xc/me.key)"
xc list backup.tar.zst.age --identity ~/.config/xc/me.key
xc extract backup.tar.zst.age --identity ~/.config/xc/me.key
xc info backup.tar.zst.age                        # who can open it, without the key
```

### Recipients and identities

- `-r RECIPIENT` encrypts to one public key. Repeat it for more people; each can open the archive
  alone. `-R FILE` reads recipients one per line, as `age -R` does.
- `--identity FILE` opens an archive with the identities in FILE: the lines `age-keygen` writes.
  Repeat it for more files.
- **Post-quantum keys** (`age1pq1…`, from `age-keygen` 1.3 and later, which makes them by
  default) are the ones to use.
- **X25519 keys** (`age1…`, from `age-keygen -pq=false` or older age) still work, with a
  warning, because a future quantum computer could open the archive.
- **Mixing the two kinds is refused.** Whoever breaks the X25519 key could read the archive, so
  the post-quantum key would protect nothing.
- **SSH keys and age plugins aren't accepted yet** (PQ3.7).

### Passphrases

Without `-r` or `-R`, xc encrypts with a passphrase:

- It asks twice on the terminal, or reads `--password-file FILE` or `--password-fd N`.
- The passphrase goes through scrypt. By default age picks the cost that takes about a second on
  the machine that encrypts. `--work-factor N` sets log2 of the cost instead, from 10 to 30.
- When opening, xc refuses a cost more than 16 times that second on the machine that opens, as
  age does. This stops a crafted file from tying up the machine for hours.

A quantum computer speeds up guessing a passphrase by at most a square root (Grover's algorithm).
So a long random passphrase stays safe, and a short one is weak either way. xc doesn't check
passphrase strength yet (PQ3.5).

### What age protects

| Threat | Protected? |
| --- | --- |
| Someone with the file reads member names, sizes, times or contents | **Yes.** All of it is inside the encrypted payload, including the tar headers. |
| Someone changes, truncates, reorders or splices the file | **Detected.** Every 64 KiB chunk is authenticated, and so is the end of the file. xc stops at the first bad chunk. |
| A future quantum computer recovers the key | **Yes** for post-quantum recipients and passphrases. **No** for X25519 recipients. |
| Someone learns roughly how big the archive is | **No.** The file is the archive's size plus about 0.03%. Padding is planned (PQ5.2). |
| Someone learns how many recipients there are, and of which kinds | **No.** The header lists one stanza per recipient. `xc info` shows them without a key; it never shows the keys. |
| Someone proves who made the archive | **No.** Anyone with a recipient's public key can make a valid file for it. Signing an encrypted archive is planned (MF5.3). |
| Plaintext left on disk by xc | **None** when creating, listing, showing, reading or testing. Extraction writes what you ask it to. See below. |
| Malware on the machine while the archive is open | **No.** Encryption can't help once the key is in use. |

### Plaintext on disk (PQ1.6)

- **Creating.** The staged file beside the archive receives only ciphertext, so a crash leaves no
  plaintext behind.
- **Reading.** `list`, `info`, `cat` and `view` decrypt in memory. xc never caches the index of
  an encrypted archive, because the index holds names and sizes.
- **Pipes.** An archive read from a pipe is spooled to a temporary file as ciphertext.
- **Tests.** One test checks all of this. It searches `TMPDIR`, the cache and the archive's
  folder for a marker in names and contents after each command.

Keys in memory are zeroized when dropped, by the `age` crate. They aren't locked out of swap yet,
and core dumps aren't turned off while a key is held (PQ5.4).

### Not yet

| Limitation | Planned in |
| --- | --- |
| Only a tar can go inside age. | PQ4.4 |
| `--manifest`, `--sign`, `--verify`, `--split-size` and `--for` are refused with `.age`, because their output would sit beside the archive in the clear. | MF1.3, MF5 |
| No ASCII armour. | PQ1.5 |
| Reading one member seeks as it does without age: seekable `.tar.zst` and plain tar jump to it, other compressed tars decode from the start. Nobody has measured this against PQ4.1's targets. | PQ4.1 |
| Jobs that run through the engine without a terminal, such as xxtract, can't be given a key yet. | API-6 |

## ZIP passwords

`xc create a.zip DIR --encrypt aes` writes WinZip AES-256 ZIPs, which most unzip tools open.
ZIP encryption covers contents only:

- member names, sizes, dates and the number of members stay readable without the password;
- there is no protection against quantum computers beyond the password's own length;
- `--encrypt zipcrypto` writes the legacy method, which is broken: anyone can open it with
  public tools. xc warns.

Use age for anything private. Use ZIP only when the recipient can't install anything.

## Algorithms

| Use | Algorithm | Standard | Library |
| --- | --- | --- | --- |
| age file format | age v1 | [age-encryption.org/v1](https://age-encryption.org/v1) | `age` 0.13.0, pinned |
| Payload | ChaCha20-Poly1305, STREAM, 64 KiB chunks | RFC 8439 | `chacha20poly1305`, through `age` |
| Header MAC and key derivation | HMAC-SHA-256, HKDF-SHA-256 | RFC 2104, RFC 5869 | RustCrypto, through `age` |
| Post-quantum recipient | HPKE with hybrid ML-KEM-768 + X25519 | FIPS 203, RFC 7748, RFC 9180 | RustCrypto `ml-kem` and `x25519-dalek`, through `age` |
| X25519 recipient | X25519 | RFC 7748 | `x25519-dalek`, through `age` |
| Passphrase | scrypt, r = 8, p = 1 | RFC 7914 | `scrypt`, through `age` |
| ZIP AES | WinZip AE-2, AES-256, PBKDF2-HMAC-SHA1 | WinZip's AE specification | libarchive, to read and write |
| Manifest digests | BLAKE3, SHA-256, SHA-512 | BLAKE3 spec, FIPS 180-4 | `blake3`, `sha2` |
| Signatures | Ed25519 (minisign), ML-DSA-65, optionally SLH-DSA | RFC 8032, FIPS 204, FIPS 205 | `minisign`, `aws-lc-rs` 1.19.0, `slh-dsa` |

The library choice for ML-KEM is open (CR1.2). Using `age` settles it for archives, because the
recipient is age's own code.

## Opening archives without xc

| Archive | Stock tools |
| --- | --- |
| `.tar.zst.age` and the other tars inside age | `age -d -i KEY a.tar.zst.age \| tar -x --zstd`. Post-quantum keys need age 1.3 or later; xc is tested against Go age 1.4. |
| Passphrase `.age` | `age -d a.tar.age \| tar -x` (age asks for the passphrase) |
| AES ZIP | 7-Zip, WinZip, macOS Archive Utility, `bsdtar` |
| Signed manifest | `minisign -V -m a.tar.zst.manifest -p NAME.xc-sign.pub`, then `b3sum -c` on an export. See [manifest.md](manifest.md#stock-verification-tools). |

## Checks

`crates/xc-cli/tests/age.rs` runs against Go age when it is installed:

- files go both ways for post-quantum keys and passphrases (the passphrase one on a terminal);
- X25519 files written by xc open in Go age;
- wrong keys and passphrases fail as such;
- mixed recipients are refused;
- the plaintext scan above.

CI doesn't install Go age yet (CR1.4). The age format's own test vectors and fuzzing of age
headers are CR1.3.
