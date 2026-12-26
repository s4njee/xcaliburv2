# Threat model

What xxbackup protects, from whom, how, and where that ends. Each protection names its story
in [plan.md](../plan.md) and the test that shows it. What is planned says so.

## What is worth protecting

1. The content of the backed-up files, and their names, sizes, owners and times.
2. That a restore gives back exactly what was backed up.
3. That snapshots are still there when they are needed.
4. The keys: the identity of the repository, passwords, signing keys and storage credentials.
5. The computer that restores: a repository must not write outside the target or run anything.

## Who we expect

| Who | Can | Cannot |
|---|---|---|
| Storage: its operator, or a thief of the disk | Read, change, delete, reorder and keep old copies of all objects | Read the keys |
| Network | The same for what passes by | Break TLS or SSH |
| Compromised client | Everything the backup user can, with the password in its memory | Reach another computer's signing key |
| Insider with a password of the repository | Read all of its snapshots, and write new ones | Sign as another computer |
| Ransomware on the client | Encrypt files, and delete what the storage credentials let it | Get more rights at the storage than the client has |
| Author of a hostile repository | Choose every byte that a restore reads | — |

Whoever controls the computer while it backs up or restores can see what it sees. Nothing here
helps against that.

## Protections

### Reading the backups

| Protection | Story | Test |
|---|---|---|
| Every object except `config.json`, the two guides, `parts.b3` and locks is encrypted with age, and content IDs are keyed. Storage cannot look for a known file by its digest. | SEC-1 | `an_encrypted_repository_reveals_nothing` in [local](../crates/xxbackup/tests/local.rs) |
| The password goes through scrypt (N = 2^18) before it opens the wrapped identity. | FMT-3 | `the_password_shows_up_nowhere` in [local](../crates/xxbackup/tests/local.rs) covers its handling |
| Passwords are never arguments, and are in no log, cache or repository. | SEC-6 | the same |
| Several people can have their own keys. | SEC-2 | `keys_are_added_changed_removed_and_printed` in [local](../crates/xxbackup/tests/local.rs) |

### Changing the backups

| Protection | Story | Test |
|---|---|---|
| The commit has the BLAKE3 digest of all it needs, down to every file. Restore checks each byte before it keeps it. | FMT-4, RES-1 | `damaged_content_never_stays_and_the_rest_comes_back` in [restore](../crates/xb-core/tests/restore.rs) |
| `check` finds missing, short and changed objects. `check --storage` does so without a key. | RET-3 | `every_kind_of_damage_is_named` and `storage_is_checked_without_the_key` in [check](../crates/xb-core/tests/check.rs) |
| Signatures show that a snapshot comes from a known computer and was not changed. | SEC-4 | [signatures](../crates/xb-core/tests/signatures.rs) |

### Losing the backups

| Protection | Story | Test |
|---|---|---|
| Objects are written once and never replaced. Only prune deletes data, after a grace period, alone, and it stops when in doubt. | RET-2, RET-8 | `doubt_stops_the_deletion` and `concurrent_backups_and_prunes_lose_nothing` in [prune](../crates/xb-core/tests/prune.rs) |
| `forget` refuses to remove everything by accident. | RET-1 | `tags_and_groups` in [retention](../crates/xb-core/tests/retention.rs) |
| The recovery kit opens the repository with stock tools when the password or xxbackup is gone. | SEC-2, FMT-6 | [doomsday](../scripts/doomsday.sh) |
| With Object Lock, nobody deletes what a restore needs before its time, also with all credentials. | STO-3 | `locked_objects_stay_in_s3` in [backend](../crates/xb-store/tests/backend.rs), run by `scripts/test-s3.sh` |
| `xxbackup role print backup` gives a computer credentials that add and read, and cannot delete, replace or forget. | SEC-5, STO-5 | `a_served_repository_only_grows_for_an_append_only_client` in [local](../crates/xxbackup/tests/local.rs), and each role against S3 and OpenSSH in [test-s3.sh](../scripts/test-s3.sh) and [test-ssh.sh](../scripts/test-ssh.sh) |
| A server that listens lets in only computers whose keys it was told, and only to the folders it was told. | XS-3 | `a_known_computer_backs_up_and_restores_without_ssh` in [iroh](../crates/xxbackup/tests/iroh.rs) |
| What goes to a server over UDP is encrypted and checked with a key that the server makes for each stream, and that crosses only the SSH or iroh connection. The rules of the server hold there too, and only the data of large objects is taken. The ports are closed unless `serve --udp-ports` opens them for a client that is let in. | XS-5 | [udp](../crates/xb-store/tests/udp.rs), and those of `xs-blast` |
| A server refuses a part whose bytes do not match its name. | STO-5 | `a_part_with_another_name_than_its_digest_is_refused` in [serve](../crates/xb-store/tests/serve.rs) |

### Attacking the computer that restores

| Protection | Story | Test |
|---|---|---|
| Restore never follows a link out of the target and refuses paths that lead elsewhere. A link in the snapshot comes back as it was, also one that leads out, and nothing is written through it. | RES-1 | `symlinks_in_the_target_lead_nowhere` and `manifests_cannot_write_outside_the_target` in [restore](../crates/xb-core/tests/restore.rs) |
| Sizes in a repository are limits, not promises. Work factors above 2^22 are refused. | FMT-3, FMT-4 | none that tries the limits yet (QA-2). `rejects_a_seek_table_that_does_not_cover_its_frames` covers damaged tables |
| Terminal control characters in names are shown, not sent. | RES-2 | `files_are_listed_found_and_compared` in [local](../crates/xxbackup/tests/local.rs) |
| Every parser of repository data, of the server protocol and of imported archives is fuzzed. The nightly runs in CI are still to come. | QA-2 | [fuzz](../fuzz/README.md) |

### The backup service

`xxbackupd --system` runs as root, because it reads all files. It listens only on a socket in the file
system, never on the network.

| Protection | Story | Test |
|---|---|---|
| The kernel says who is at the other end of the socket. The service of a user obeys this user and root. That of the computer asks polkit about everybody else, and both actions ask for the password of an administrator. | DMN-2 | `a_folder_that_others_can_change_is_refused` in [daemon](../crates/xxbackupd/tests/daemon.rs) for the place of the socket, and users with each right in [test-systemd.sh](../scripts/test-systemd.sh) |
| The systemd unit gives it only the capabilities to read and to restore, and lets it write only in its own folders. | DMN-1 | [test-systemd.sh](../scripts/test-systemd.sh) |
| Settings are readable only for the user of the service. Passwords are in files that they name. Messages, errors and logs do not repeat the addresses of channels, which can be secret. | DMN-5 | the tests in [notify](../crates/xxbackupd/src/notify.rs) |
| The desktop app speaks to the service and never opens a repository or sees a password of one. | GUI-1 | `dependencies` in [xb-ui](../crates/xb-ui/tests/dependencies.rs) |

### Losing one place

| Protection | Story | Test |
|---|---|---|
| A replica gets only parts whose bytes match their names, and replication deletes nothing in it. | RET-5 | `a_repository_is_replicated_without_its_password` in [local](../crates/xxbackup/tests/local.rs) |
| A repair changes nothing that is stored, names each file that is lost, and signs again only what the same key had signed. | RET-4 | `a_repair_saves_what_a_lost_part_did_not_have` and `a_repair_makes_new_lists_and_signs_only_what_was_signed` in [local](../crates/xxbackup/tests/local.rs) |

## What we do not protect

- **Who may manage the service of the computer is root.** Plans have commands that run before and after a
  backup, and a restore can write anywhere the unit allows. Give the polkit action
  `dev.xxbackup.daemon.manage` only to people who may be root anyway. The action to read shows names of
  files and folders of all users.
- **Programs of the same user** can do all that the user can with the service of that user. So can a
  plan file that someone else can change.
- **Messages leave the computer.** They have the names of the plan, the repository and the host, and
  what went wrong. Use a topic or an address that nobody can guess.
- **A replica has the same keys.** A password that opens one opens the other, and a key that was removed
  from one stays in the other until somebody removes it there. Indexes, manifests and other small objects are
  not checked on their way, because that needs the password. Run `check` on the replica now and then.

- **A compromised client can delete the repository** if its storage credentials allow it, unless
  the repository has locks. `role print backup` makes credentials that only add. With them a
  compromised client can still fill the storage (`serve --quota` limits that), add snapshots with
  any content, name and date, and hold prune off with new leases. Rules that keep the newest N
  snapshots could then keep only its own. Look at the snapshots before you forget any, and prefer
  rules with dates.
- **Locks protect versions, not the view.** With locks, someone with the credentials can still hide
  objects behind delete markers or newer versions, and change the config for later backups.
  Nothing is lost, but the old versions have to be brought back with the tools of the storage.
  Governance locks also end for credentials with the permission to bypass them. The dates
  come from the clock of the client.
- **Locks run out.** Only `prune` extends them for old parts that new snapshots use. Run it more
  often than the time you keep, from a computer that you trust.
- **Rollback.** Storage can hide the newest snapshots or bring back old ones. A signature shows who
  made a snapshot, not that it is the latest. Compare with what `snapshots` listed before.
- **Restore and signatures.** `restore` does not look at signatures yet. Run
  `check --signatures FILE` first if you do not trust the storage.
- **Unencrypted repositories** can be read by anyone who can read them, and changed without a trace
  unless they are signed.
- **Sizes and times.** Storage sees how many objects there are, how large they are and when they
  come, and host names in lock files. From this it can guess how much changed. Parts of up to
  128 MiB hide the sizes of small files and not those of very large ones.
- **Compression and chunking.** Someone who can put files of their choice into a backup and watch
  the storage can learn a little about the rest from the sizes: whether a chunk was there before
  (deduplication), or how well data next to theirs compresses. Use separate repositories for
  people who do not trust each other. `--compression off` removes the second effect.
- **Removed keys.** Someone who could open the repository may have kept its identity. Removing a key
  or changing the password does not take that back. `key rotate` gives the repository a new
  identity, and the old one opens nothing that is stored afterwards. What is there already stays
  open to it until `key rewrite` and the prunes after it, and in every copy that somebody made
  before. The new identity is wrapped for the password, so change that at the same time.
- **An old recovery kit after a rotation.** Until the first backup with the new key nothing tells
  its owner that the kit is out of date, and what they store then is encrypted to the old key.
- **The recovery kit** is the key. Treat the paper as you would the data.
- **Quantum computers.** The objects use X25519. Someone who keeps a copy until such a computer
  exists could read it then. A post-quantum key of a person protects only the wrapped identity.
- **Memory.** Passwords and keys are cleared after use, but core dumps, swap and hibernation of the
  computer can have them.

## Review

The owner's review is outstanding.
