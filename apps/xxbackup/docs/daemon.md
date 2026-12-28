# The backup service

`xxbackupd` runs backups in the background, when their time has come or when somebody asks.
`xxbackup daemon` speaks to it. One daemon serves a user, or with `--system` the whole computer.

| | For a user | For the computer |
|---|---|---|
| Start it | `systemctl --user enable --now xxbackupd` | `systemctl enable --now xxbackupd` |
| Settings | `~/.config/xxbackup/` | `/etc/xxbackup/` |
| What ran | `~/.local/state/xxbackup/` | `/var/lib/xxbackup/` |
| Who may use it | the user and root | root, and whom polkit allows |

## Set it up

Save where a repository is and where its password comes from, under a name:

```
xxbackup --repo sftp://me@nas/backups --password-file ~/.config/xxbackup/nas.password daemon add nas
```

Then write a plan, such as `~/.config/xxbackup/plans/home.toml`. The daemon reads it within ten
seconds, and `xxbackup daemon plans` says when it runs or what is wrong with it.

```toml
description = "My files"
sources = ["/home/me"]          # paths from the root
one-file-system = true
rpo = "2d"                      # how old the last good backup may get

[exclude]                       # the options of `xxbackup backup` with these names
patterns = ["**/node_modules/", "re:\\.tmp$"]
caches = true
larger-than = "20GB"

[schedule]
every = "1h"                    # or cron = "0 2 * * *"
windows = ["18:00-08:00"]       # start only then
jitter = "5m"                   # start up to this much later
full-scan = "02:00"             # the first run after this reads every file
catch-up = true                 # make up for runs that were missed

[conditions]                    # a scheduled run waits for these
ac-power = true
unmetered = true
idle = "10m"

[hooks]
before = "/usr/local/bin/pause-sync"
timeout = "5m"

[[app]]                         # see docs/apps.md
kind = "postgres"               # or mysql, sqlite, container
container = "db"
databases = ["shop"]            # without it all

[retention]                     # without it all snapshots stay
last = 24
daily = 14
monthly = "unlimited"
prune = true                    # and delete what nothing needs any more

[drill]                         # try to restore, to see that it works
every = "30d"                   # or cron
files = 200                     # at most so many, chosen at random
size = "2GB"                    # and at most so big together
command = "test -s home/me/notes.txt"

[[destination]]
repository = "nas"
role = "primary"                # or offsite, immutable
```

- Each destination gets its own backup. They carry the tag `plan:NAME`. Retention looks only at the
  snapshots with this tag from this computer.
- Leave out `[retention]` for a repository to which this computer can only add.
- Several missed runs are made up for by one. A backup that a stop or a power cut interrupted starts
  again with the daemon and goes on from its checkpoint, unless `catch-up` is off.
- What cannot be found out counts as fulfilled: a computer without NetworkManager is never metered,
  and a Mac cannot tell.
- `xxbackup daemon run home` runs a plan at once, whatever its schedule and conditions.

- A drill restores from the newest snapshot of the plan in each destination to a private temporary folder, compares
  the files and deletes them. `full = true` takes the whole snapshot and `scratch` names another place for the
  folder. The command runs in it with `sh`, and the drill fails if it does. `xxbackup daemon drill home` starts one
  at once. With `--system` the folder has to be one that the service may write to.

- The daemon does not save a plan over a file that it cannot read, so a mistake made by hand is not lost
  with the rest of the file.
- The desktop app asks the daemon to try a plan before it saves it: what the patterns leave out, when it runs
  next and which snapshots stay.

## Plans as code

`xxbackup plan` works with plan files that are kept elsewhere, such as in a git repository:

- `xxbackup plan validate FILE...` finds mistakes, with line and column. It needs no daemon.
- `xxbackup plan diff FILE...` shows what an import would change. The exit code is 3 if anything would.
- `xxbackup plan import FILE...` gives the plans to the daemon. The name of the file is that of the plan.
- `xxbackup plan export --to DIR` writes the daemon's plans into a folder.

Editors that know JSON Schema can use [plan.schema.json](plan.schema.json). Tools that manage
configurations can also put the files in place themselves, because the daemon reads them again. With Ansible:

```yaml
- name: Backup plan
  ansible.builtin.template:
    src: home.toml.j2
    dest: /etc/xxbackup/plans/home.toml
    owner: root
    mode: "0600"
    validate: xxbackup plan validate %s
```

## Jobs

A repository has one job at a time that writes, and a prune has it alone. A restore or a check may run
beside a backup. What people ask for comes before what is scheduled. `daemon.toml` has the limits:

```toml
concurrent-jobs = 2    # that write at the same time, in different repositories
history-days = 365     # how long `xxbackup daemon history` goes back
```

The daemon reads `daemon.toml` when it starts. What the Settings page of the app changes counts at once,
except `metrics`.

## Metrics, logs and traces

These are off until `daemon.toml` names them:

```toml
metrics = "127.0.0.1:9187"                      # Prometheus asks at http://127.0.0.1:9187/metrics
traces = "http://127.0.0.1:4318/v1/traces"      # a collector for OpenTelemetry, OTLP in JSON
log = "json"                                    # an object on each line, for programs that read them
```

- The metrics say when each plan last succeeded, how long it took, what it read, stored and saved, whether a
  backup is too old, how big repositories are and how long a restore took in the last drill. There is no password, so
  let only this computer or a proxy ask.
- [grafana-dashboard.json](grafana-dashboard.json) shows them. Import it in Grafana and choose the Prometheus.
- A good alert is `xxbackup_backup_overdue == 1`, and another that `up` is 0 for a day.
- Each job that ended is a trace, and each of its phases a span in it.
- In the journal, lines about jobs have the fields `XXBACKUP_JOB`, `XXBACKUP_KIND`, `XXBACKUP_PLAN`,
  `XXBACKUP_REPOSITORY`, `XXBACKUP_STATE` and `XXBACKUP_SNAPSHOT`: `journalctl XXBACKUP_PLAN=home`.

## Messages

`notify.toml` says who hears how backups went. Send a test with `xxbackup daemon notify phone`.

```toml
[[channel]]
name = "phone"
kind = "ntfy"
url = "https://ntfy.sh/my-secret-topic"

[[channel]]
name = "mail"
kind = "email"
url = "smtps://mail.example.org"        # smtp:// must offer STARTTLS
from = "backup@example.org"
to = ["me@example.org"]
user = "backup"
password-file = "/home/me/.config/xxbackup/mail.password"
digest = "08:00"                        # one message each day in the place of many

[[channel]]
name = "watchdog"
kind = "ping"                           # as Healthchecks.io: /start, /fail or the address itself
url-file = "/home/me/.config/xxbackup/ping.url"
plans = ["home"]                        # all plans unless given

[[channel]]
name = "screen"
kind = "desktop"                        # only the daemon of a user
on = ["success", "warning", "failure", "overdue"]
```

- The kinds are `desktop`, `email`, `ntfy`, `ping`, `slack`, `teams`, `discord` and `webhook`, which gets the
  event as JSON.
- `on` chooses the events: `start`, `success`, `warning` (some files failed), `failure` and `overdue`. It is
  the last three unless given.
- `overdue` comes when the last good backup is older than the `rpo` of the plan, whether or not anything ran, and
  again each day until there is one.
- An address can be a secret. Keep the file to yourself with `chmod 600`, or use `url-file`.
- `curl` sends all but `desktop`, which needs `notify-send` on Linux. A message that cannot be sent is tried
  three more times within four minutes. Only jobs of plans send messages.

## Passwords

The daemon asks nobody for a password. It reads it from the file or the command that `daemon add` got, or
from a systemd credential named `xxbackup.NAME` for the repository, or `xxbackup.password` for all.

### From a key service

The password command can ask a key service, so that no password lies on the disk. Give the computer a password of
its own for that. Then you can take its right away later, and your own password and the recovery kit still open the
repository when the service is gone.

Here Vault, or OpenBao with `bao` in place of `vault`, wraps the password. The key never leaves it:

```text
vault secrets enable transit
vault write -f transit/keys/xxbackup
echo 'path "transit/decrypt/xxbackup" { capabilities = ["update"] }' | vault policy write xxbackup -

head -c 32 /dev/urandom | base64 > /dev/shm/new
xxbackup --repo sftp://me@nas/backups --password-file mine key add --new-password-file /dev/shm/new
vault write -field=ciphertext transit/encrypt/xxbackup plaintext=- < /dev/shm/new > /etc/xxbackup/nas.wrapped
rm /dev/shm/new

xxbackup --repo sftp://me@nas/backups --password-command \
    'vault write -field=plaintext transit/decrypt/xxbackup ciphertext=@/etc/xxbackup/nas.wrapped' \
    daemon --system add nas
```

The service needs `VAULT_ADDR` and a token with that policy alone, from Vault Agent or in `VAULT_TOKEN`, which an
`EnvironmentFile=` of the unit can set. Other key services do the same with their own programs. Wrap the 32 random bytes
of `base64 -d /dev/shm/new` with AWS, and the file itself with Google:

| | Password command |
|---|---|
| AWS KMS | `aws kms decrypt --ciphertext-blob fileb:///etc/xxbackup/nas.wrapped --query Plaintext --output text` |
| Google Cloud KMS | `gcloud kms decrypt --location L --keyring R --key K --ciphertext-file /etc/xxbackup/nas.wrapped --plaintext-file -` |
| Azure Key Vault | `az keyvault secret show --vault-name V --name N --query value --output tsv`, for a password that is kept there |

- The service asks each time that it opens the repository. If the key service refuses or is away, the job fails, and
  its error says what the program said. Backups go on with the next run once the right is back.
- **To shut a computer out for good**, take its right away, and remove its password with `xxbackup key list` and
  `key remove`. If somebody could have copied the password, [change the key](runbooks.md#change-the-key).
- **In an emergency**, when the key service is gone too, your own password or the recovery kit is enough:
  `xxbackup --password-file mine restore ...` on any computer. Keep both outside of the key service.
