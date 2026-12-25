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
| An archive only you, or people you name, can read | `xc create a.tar.zst.age DIR -r NAME` | Holders of the matching identity, with xc or `age -d` |
| An archive opened with a passphrase | `xc create a.tar.zst.age DIR` (asks twice) | Anyone with the passphrase, with xc or `age -d` |
| A ZIP for someone without xc or age | `xc create a.zip DIR --encrypt aes` | Anyone with the password, with 7-Zip, WinZip or macOS Archive Utility |
| The same with the names hidden, for someone with 7-Zip | `xc create a.7z DIR --encrypt aes` | Anyone with the password, with 7-Zip or another program that opens protected 7z |
| Proof of who made an archive | `--sign NAME`, for an archive inside age too | Anyone; checks with `minisign -V` or `xc verify` |

Encryption hides contents and signing proves origin. An archive can have both.

## Archives inside age

A name ending in `.age` puts the whole archive inside an age file. For standard output, use
`--encrypt age` with `--format`. The archive inside is what the name minus `.age` says: a tar
(`.tar`, `.tar.zst`, `.tar.gz` and the others) or a ZIP. xc reads any age file whatever its name,
with any archive inside that it reads without age. Every reading command takes it: `list`, `info`,
`cat`, `view`, `extract` and `test`. Only a tar can come from a pipe.

Encryption costs little time: up to four threads encrypt and decrypt. A plain tar, a ZIP and a
seekable `.tar.zst` are read only where a command needs them, and every 64 KiB that is read is
checked first.

```sh
xc key new laptop                                 # once: a post-quantum key
xc create backup.tar.zst.age project/ -r laptop
xc list backup.tar.zst.age                        # xc finds the key by itself
xc extract backup.tar.zst.age
xc info backup.tar.zst.age                        # who can open it, without the key
```

`--armor` writes the age file as text, for mail and paste. It is a third larger, and refused above
16 MiB. xc reads both forms.

### Keys

`xc key new NAME` makes a key pair:

- The private half is `keys/encryption/NAME.key` under xc's data folder
  (`~/.local/share/xcalibur/xc`, or `$XDG_DATA_HOME/xcalibur/xc`), mode 0600. It is an age identity
  file, so `age -d -i` opens archives with it. The public half is beside it, in `NAME.pub`.
- `--protect` encrypts the private half with a passphrase, as `age -p` does. `xc key protect NAME`
  does it later, and `--keyring` also saves the passphrase in the system's keyring, so that xc
  asks only when the keyring is locked.
- `xc key show NAME` prints the public half to give to others. `xc key list` shows every key with
  its fingerprint, such as `xc:7f3a-91c2-04de-b816`. `--json` gives both to scripts.
- `xc key export NAME --paper` prints the private key with a checksum on every line and a QR code,
  for a drawer. `xc key import --paper` reads it back.

**A lost key is a lost archive.** Nobody can recover it. Encrypt to a second key that is kept
offline, or print the first one.

To open an archive, xc tries the keys it keeps that could fit, first those that need no
passphrase. `--identity NAME` or `--identity FILE` uses that key only, and `--identity-fd N` reads
one from a descriptor. On a machine without a terminal, `--password-file` or `--password-fd`
unlocks a protected key.

### Other people's keys

```sh
xc key add-recipient ann age1pq1…  --fingerprint xc:7f3a-91c2-04de-b816
xc key add-recipient team ann bob --file more-keys.txt
xc create plan.tar.zst.age plan/ -r team -r laptop
```

Compare the fingerprint with what the key's owner reads out from `xc key list`: whoever swaps the
key on its way to you could otherwise read everything you encrypt to it. An archive opens only for
the keys it was made for, so add your own as well.

When a command names nobody, xc looks further:

1. The nearest `.xc-recipients` file in the source's folder or above it: public keys as `age -R`
   reads them, or names, one a line. A file that belongs to another user is refused.
2. The setting `encrypt.recipients` in xc's [configuration](../README.md), such as
   `recipients = ["laptop", "backup-offline"]` under `[encrypt]`.
3. A passphrase.

xc says which keys it took from the first two. A passphrase given with `--password-file` or
`--password-fd` always counts as naming someone.

### Recipients and identities

- `-r` takes a name or a public key. Repeat it for more people; each can open the archive alone.
  `-R FILE` reads recipients one per line, as `age -R` does.
- **Post-quantum keys** (`age1pq1…`, from `xc key new`, or `age-keygen` 1.3 and later) are the
  ones to use.
- **X25519 keys** (`age1…`, from `xc key new --classic` or older age) still work, with a warning,
  because a future quantum computer could open the archive. `--classic-ok` accepts that, and the
  setting `encrypt.require-pq = true` refuses such keys altogether.
- **Mixing the two kinds is refused.** Whoever breaks the X25519 key could read the archive, so
  the post-quantum key would protect nothing.
- **SSH keys aren't accepted.**
- **Hardware keys** are below.

### Hardware keys

A key on a YubiKey, in a TPM or in a Mac's Secure Enclave never leaves it. xc uses one through its
[age plugin](https://github.com/FiloSottile/awesome-age#plugins), a program called `age-plugin-NAME`
that has to be on the `PATH`. There are two ways, and they protect different things.

**The hardware protects a key that xc keeps.** This is the one to use:

```sh
age-plugin-yubikey --identity > yubikey.txt        # what finds the key on the YubiKey, not the key
xc key new laptop --plugin yubikey.txt
xc key export laptop --paper                       # for a drawer: a lost YubiKey is a lost key
xc create plan.tar.zst.age plan/ -r laptop
```

Archives are encrypted to the post-quantum key `laptop`, and only opening one needs the YubiKey. The
private half, `laptop.key`, is encrypted to the hardware, and `laptop.plugin` beside it is a copy of
`yubikey.txt`. Both together open archives with stock tools: `age -d -i laptop.plugin laptop.key` gives
the private key.

- `xc key protect NAME --plugin FILE` does it to a key that is there, also to a signing key with
  `--sign`. xc opens the result with the hardware once before it replaces the file.
- It protects the key while it is stored. While xc uses the key, it is in memory, as any other.
- Somebody with a quantum computer, and a copy of `laptop.key`, could open that. A copy of an archive
  is not enough.

**An archive is encrypted to the hardware itself**, with `-r age1yubikey1…`, and opened with
`--identity yubikey.txt`. The private key never reaches the computer's memory. But the plugins use
classical keys, so a copy of the archive is open to a future quantum computer. That is why it needs
`--classic-ok`, can't be mixed with post-quantum recipients, and is refused with
`encrypt.require-pq = true`.

xc shows what the plugin says, such as that it waits for a touch, and asks for a PIN on the terminal.
With `--no-input` it doesn't ask. Neither an archive nor its header can choose a plugin: only the keys and
recipients that you name do.

### Changing who can open an archive

`xc rekey` replaces the archive in place, once the new one is complete and has been checked. It
needs a key, or the passphrase, that opens the archive now.

```sh
xc rekey a.tar.zst.age -r laptop -r anna          # these two, and nobody else
xc rekey a.tar.zst.age --add -r anna              # everyone who can now, and anna
xc rekey a.tar.zst.age --remove old-laptop        # everyone who can now, but not old-laptop
xc rekey backups/ --recursive --keep-going -r laptop
```

- **Header only.** The contents stay as they are, under the same key, so it is fast: 0.1 s for 2 GB.
  When the header gets longer, macOS has to copy the file, and so does Linux where the file system
  can't share blocks.
- **`--fresh-key`** encrypts the contents again under a new key. It is the default when an archive
  goes from X25519 to post-quantum recipients: whoever breaks the old header has the old key.
  `--header-only` changes just the header there too. The output says which of the two was done.
- **`--remove`** needs the private key of whoever goes. An age header does not say whose it is, so
  nothing else shows which part belongs to them. Without that key, list everyone who stays.
- **Passphrases.** `--password-file` has the old one, and `--new-password-file` the new one. Without
  recipients and without that file, xc asks.
- **Folders.** `--recursive` changes files named like archives, such as `NAME.tar.zst.age`, and
  leaves other age files alone.
- A `.sha256` file beside the archive is updated.

No rekey reaches a copy that somebody already has: the old keys still open it.

`xc convert secret.zip secret.tar.zst.age -r laptop` moves an archive with a password into age. It
reads the ZIP or 7z and writes ciphertext, with no plaintext on the disk. The other way, `xc convert
a.tar.zst.age a.zip` writes an archive that is not encrypted. The original stays, so delete it when
the new one has been tried.

### Changing what is in an archive

```bash
xc add backup.tar.zst.age notes.txt
xc rm backup.tar.zst.age 'old/*'
xc mv backup.tar.zst.age draft final
```

These need the key or the passphrase, and whoever could open the archive still can. A header doesn't
say who that is, so xc keeps the header, and with it the file key. The salt is new, so the contents are
encrypted under another key than before. Someone who could open the archive once, and was taken away
with `xc rekey --remove`, may have kept the file key and could then read what is added later. Use
`xc rekey --fresh-key` first if that matters.

Armor and padding stay as they were, manifests and the `.sha256` file are made again, and nothing is
written to the disk in the clear. A signed archive is refused until the signature is removed.

### Passphrases

Without recipients, xc encrypts with a passphrase:

- It asks twice on the terminal, or reads `--password-file FILE` or `--password-fd N`.
- The passphrase goes through scrypt. By default age picks the cost that takes about a second on
  the machine that encrypts. `--work-factor N` sets log2 of the cost instead, from 10 to 22.
- When opening, xc refuses a cost over 2^22, as Go age does. That one takes 4 GiB of memory. This
  stops a crafted file from tying up the machine for hours.

### How strong a password has to be

xc refuses a new passphrase or password that is easy to guess, for archives inside age, ZIPs and
protected keys alike. `--weak-ok` accepts it anyway.

- It estimates the guesses that a cracker needs, who tries common words, names, dates, keyboard
  runs and small changes to them first. Under about 80 bits is refused, with how long it would
  last. Sixteen random letters and digits pass.
- `xc key passphrase` prints eight random words from a list of 2048, which is 88 bits.
- The estimate can't know that a phrase is a quotation, or that the password is used elsewhere.

**Against quantum computers**, a long password is enough. Grover's algorithm finds a key in the
square root of the tries, so AES-256 and ChaCha20 keep the strength of a 128-bit key, which is out
of reach. The same holds for the password: 80 bits would take 2^40 steps, but each step is a whole
run of scrypt on a quantum computer, one after another, since the search doesn't split well over
many machines. For a secret that must last for decades, use a post-quantum key, or two suggested
passphrases one after the other.

### What age protects

| Threat | Protected? |
| --- | --- |
| Someone with the file reads member names, sizes, times or contents | **Yes.** All of it is inside the encrypted payload, including the tar headers. |
| Someone changes, truncates, reorders or splices the file | **Detected.** Every 64 KiB chunk is authenticated, and so is the end of the file. xc stops at the first bad chunk. |
| A future quantum computer recovers the key | **Yes** for post-quantum recipients and passphrases. **No** for X25519 recipients. |
| Someone learns roughly how big the archive is | **Partly.** Padding leaves four possible sizes between 1 GiB and 2 GiB, and as many in every other doubling. See [Size](#size-pq52). |
| Someone learns how many recipients there are, and of which kinds | **No.** The header lists one stanza per recipient. `xc info` shows them without a key; it never shows the keys. |
| Someone proves who made the archive | **No.** Anyone with a recipient's public key can make a valid file for it. Sign it as well with `--sign NAME`; see [Manifests and signatures](#manifests-and-signatures-mf5). |
| Plaintext left on disk by xc | **None** when creating, listing, showing, reading or testing, but for one exception on macOS. Extraction writes what you ask it to. See below. |
| Malware on the machine while the archive is open | **No.** Encryption can't help once the key is in use. |

### Manifests and signatures (MF5)

`xc create a.tar.zst.age DIR --manifest` makes two manifests:

- **Beside the archive**, `a.tar.zst.age.manifest` has the size and the digest of the encrypted file,
  and nothing about what is in it. Anyone can check the file with `xc verify a.tar.zst.age`, or with
  `xc manifest a.tar.zst.age.manifest --export b3sum | b3sum -c`.
- **Inside a `.tar.zst.age`** is the list of its members. `xc verify a.tar.zst.age --members` checks
  every one, and takes the key. `xc manifest a.tar.zst.age --inside` prints the list. Other archives
  inside age, such as `.tar.gz.age` and `.zip.age`, have only the manifest beside them.

The digests inside are BLAKE3 with a key that follows from the archive's own. So whoever gets the list
without the files can't tell from it that you have a certain known file, though names and sizes may
still say so. The manifest calls them `blake3-keyed`. `--plain-hashes` records ordinary ones, or those
that `--hash` names, to compare with public sums. Without it, `--hash` counts only for the manifest
beside the archive. An archive that another tool decrypted keeps its list, but its keyed digests can't
be checked any more.

`--sign NAME` signs the manifest beside the archive. The digest there covers the whole encrypted file,
and so the list inside: neither can be swapped. `xc verify --key` checks the signature first, then the
file, and decrypts only after both. `xc sign` signs an archive that exists, without its key. It says
that this is the file you signed, and can't check what is inside. The signature shows everyone who
signed.

Extraction also checks both manifests, the outer one before anything is decrypted. From a pipe it
relies on age alone, which authenticates every byte.

`xc rekey` updates both. It refuses an archive with a signature beside it, because the signature would
no longer match: remove it, and sign the archive again.

### Size (PQ5.2)

The size of an archive can give away what is in it: a known set of files makes a known size. So xc
pads what it puts inside age to the next power of 2^(1/4). That is 9% larger on average and 19% at
most, and 4 KiB at least.

- The padding is something every reader skips: zeros after a tar or a tar.xz, an empty member after
  a tar.gz, and a skippable frame in a tar.zst. `age -d` and the usual tools read the archive.
- Archives in other formats are not padded, and `--pad` refuses them.
- `--no-pad` leaves it out, and `encrypt.pad = false` in the configuration does so always.
- Sizes on either side of a step can still be told apart, and so can one archive that grows from
  day to day.

### Plaintext on disk (PQ1.6)

- **Creating.** The staged file beside the archive receives only ciphertext, so a crash leaves no
  plaintext behind. On macOS, a ZIP carries the extended attributes and access lists of its files.
  The system writes those to a file only, so they pass through a temporary one that has no name.
  Names and contents of members never do.
- **Reading.** `list`, `info`, `cat` and `view` decrypt in memory. xc never caches the index of
  an encrypted archive, because the index holds names and sizes.
- **Pipes.** An archive read from a pipe is spooled to a temporary file as ciphertext.
- **Tests.** One test checks all of this. It searches `TMPDIR`, the cache and the archive's
  folder for a marker in names and contents after each command.

### Keys in memory (PQ5.4)

- From the moment xc reads a password or a private key, it leaves no core file, and on Linux no
  other process of yours can read its memory.
- Passwords are kept on pages that are locked out of swap, where the system's limit allows it, and
  overwritten when they are dropped.
- The key of the archive's contents is on such pages too, apart from short-lived copies that are
  overwritten. Inside the `age` crate, identities, passphrases and the file key it comes from are
  overwritten when they are dropped, but not locked: they could reach swap. Encrypt swap if that
  matters.
- A test runs the commands with a known password and a known private key, and searches output,
  events, manifests and every file they leave for both (ENC-3).

### Not yet

| Limitation | Planned in |
| --- | --- |
| xc makes no 7z or RAR inside age and changes none, because their writers need a copy on the disk. It reads them. | |
| `--split-size`, `--for` and `--outboard` are refused with `.age`, and so is `xc cat --verify`: age already authenticates every byte that is read. | |
| Reading one member seeks as it does without age: seekable `.tar.zst` and plain tar jump to it, other compressed tars decode from the start. | |
| xxtract can't be given a key yet. The engine can: a job takes the keys of the thread that starts it, or a passphrase as its password. A job in a worker process takes only a passphrase. | API-6 |

## 7z passwords

`xc create a.7z DIR --encrypt aes` encrypts the contents, the names and everything else that is said
about them, as `7z a -mhe=on` does. Without the password one sees only how large the archive is.

- The key comes from the password with 2^19 rounds of SHA-256 and a random salt, 7-Zip's own setting.
  That slows guessing down much less than scrypt, which age uses, so the password has to be better.
- Nothing notices a deliberate change: 7z has checksums of the contents, but no authentication.
- `add`, `rm` and `mv` refuse such an archive, and so do `--split-size` and `--reproducible`.

Age is stronger. Use 7z when the recipient has 7-Zip and nothing else.

## ZIP passwords

`xc create a.zip DIR --encrypt aes` writes WinZip AES-256 ZIPs, which most unzip tools open.
ZIP encryption covers contents only:

- member names, sizes, dates and the number of members stay readable without the password. xc says
  so once for each archive; `encrypt.zip-note = false` or `--quiet` turns that off;
- there is no protection against quantum computers beyond the password's own length;
- `--encrypt zipcrypto` writes the legacy method, which is broken: anyone can open it with
  public tools. xc warns.

Use age for anything private. Use ZIP only when the recipient can't install anything.

## Algorithms

| Use | Algorithm | Standard | Library |
| --- | --- | --- | --- |
| age file format | age v1 | [age-encryption.org/v1](https://age-encryption.org/v1) | `age` 0.13.0, pinned |
| Payload | ChaCha20-Poly1305, STREAM, 64 KiB chunks | RFC 8439 | `ring`; tests compare it with `age` |
| Header MAC and key derivation | HMAC-SHA-256, HKDF-SHA-256 | RFC 2104, RFC 5869 | RustCrypto, through `age`; `ring` for the MAC in `xc rekey` |
| Post-quantum recipient | HPKE with hybrid ML-KEM-768 + X25519 | FIPS 203, RFC 7748, RFC 9180 | RustCrypto `ml-kem` and `x25519-dalek`, through `age` |
| X25519 recipient | X25519 | RFC 7748 | `x25519-dalek`, through `age` |
| Passphrase | scrypt, r = 8, p = 1 | RFC 7914 | `scrypt`, through `age` |
| ZIP AES | WinZip AE-2, AES-256, PBKDF2-HMAC-SHA1 | WinZip's AE specification | libarchive, to read and write |
| Manifest digests | BLAKE3, SHA-256, SHA-512 | BLAKE3 spec, FIPS 180-4 | `blake3`, `sha2` |
| Digests inside age | Keyed BLAKE3; the key comes from the file key through BLAKE3's key derivation | BLAKE3 spec | `blake3` |
| Signatures | Ed25519 (minisign), ML-DSA-65, optionally SLH-DSA | RFC 8032, FIPS 204, FIPS 205 | `minisign`, `aws-lc-rs` 1.19.0, `slh-dsa` |

[ADR 0007](adr/0007-crypto-libraries.md) says why these libraries.

## Opening archives without xc

| Archive | Stock tools |
| --- | --- |
| `.tar.zst.age` and the other tars inside age | `age -d -i KEY a.tar.zst.age \| tar -x --zstd`. Post-quantum keys need age 1.3 or later; xc is tested against Go age 1.4. |
| Passphrase `.age` | `age -d a.tar.age \| tar -x` (age asks for the passphrase) |
| AES ZIP | 7-Zip, WinZip, macOS Archive Utility, `bsdtar` |
| Signed manifest | `minisign -V -m a.tar.zst.manifest -p NAME.xc-sign.pub`, then `b3sum -c` on an export. See [manifest.md](manifest.md#stock-verification-tools). |

## Checks

- **age's test vectors.** `xc-core`'s tests read all 143 files of the specification's test suite, as
  streams and at offsets. Each opens, or fails, as it says.
- **Other tools.** `crates/xc-cli/tests/age.rs` passes files both ways with Go age 1.4 and `rage`
  0.13: post-quantum and X25519 keys that xc made, around the sizes where age's chunks end, with
  and without armour, and passphrases with Go age. CI installs both tools; elsewhere the tests skip
  what is missing.
- **What shows.** `crates/xc-cli/tests/encryption_keys.rs` checks that an encrypted archive holds no
  name, size or time in the clear, and that no password or private key appears anywhere.
- **Damage.** Fuzzing feeds damaged age headers and files to the reader, on each change and every
  night.
