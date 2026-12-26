# hosts.toml: the machines that the tools can use

`~/.config/xcalibur/hosts.toml` describes a person's machines once, for all the tools. If it doesn't exist, name a machine as
you would for `ssh`. It holds no passwords or keys.

**It is the person's file.** Read it freely. Before you change it, show what you will add. `XCAL_HOSTS=FILE` uses another one.

## Which machines are there

```console
$ cat "$XCAL_HOSTS"
[[host]]
name = "laptop"
groups = ["lan"]

[[host]]
name = "alpha"
ssh = "alpha"
groups = ["lan"]
$ xon --dry-run all -- true
laptop  run "true"
alpha  run "true"
```

`xon --dry-run` reads the file and reaches no machine, so it also checks the file and a selector.

## Add a machine

```toml
[[host]]
name = "beta"                # what the tools call it
ssh = "me@beta.example.net"  # an address, user@address, or a name from ~/.ssh/config
groups = ["lan", "encoders"]
```

| Field | Meaning |
|---|---|
| `name` | Required. 1 to 32 of `A-Z a-z 0-9 - _ .`, and not `all` |
| `ssh` | How to log in. **The one machine without it is the one that reads the file** |
| `groups` | Names for selectors |
| `roles` | `["xdis"]` lets [xdis](xdis.md) and [xd](xd.md) use it for their work |
| `slots` | How many jobs at once. Without it, each tool decides |
| `ssh_options` | More settings for `ssh`, such as `{ Port = 2222 }` |
| `address`, `port` | Where its [xsh](xsh.md) service answers |
| `transport` | `"ssh"` or `"xsh"` forces one of them. Leave it out otherwise |

A tool's own settings for a machine go in a table below it, such as `[host.xs]` or `[host.xdis]`. The keys are in
[the example file](../hosts.example.toml). An unknown key is an error, and then no tool reads the file:

```console
$ printf '[[host]]\nname = "beta"\nuser = "me"\n' > wrong.toml
$ XCAL_HOSTS=wrong.toml xon --dry-run all -- true # exits 1
xon: wrong.toml is invalid:
...unknown key
...
```

## Select machines

| Selector | Selects |
|---|---|
| `alpha` | One machine |
| `@lan` | Every machine in a group |
| `alpha,beta` | Both |
| `all` | Every machine, **also this one** |
| `all,-alpha` | All but one |
| `@lan,-@encoders` | A group without another |

It is read from left to right. A name or group that doesn't exist is an error, and nothing runs.

```console
$ xon --dry-run all,-alpha -- uptime
laptop  run "uptime"
$ xon --dry-run beta -- uptime # exits 2
...beta...
```

`xon`, `xtop --hosts` and `xnet test --hosts` take selectors. `xq --on`, `xs`, `xsum`, `xnet test` and `xsh` take one name.

## Check that a machine works

In this order, and stop at the first that fails:

```sh
ssh -o BatchMode=yes beta true      # the login works without a password
xon beta -- uname -sr               # the tools can reach it by its name
xon beta --check xs xq xsum         # which tools it has, and their versions
```

- **The first test uses ssh's name for the machine**, which is the value of `ssh`, and not `name`.
- Exit 255 is `ssh`: the machine is off, the name is wrong, or the key isn't accepted there.
- An unknown host key fails too. A person has to compare it and log in once. Don't turn the check off.
- A tool that a login finds may be missing here, because commands get a shorter `PATH`.
- `xsh ping beta` tests an [xsh](xsh.md) service, which is separate from `ssh`.

## Ask first

Changing the file changes what `all` means for every tool, and `roles = ["xdis"]` lets batch jobs use a machine. Say so when you
propose it. Reaching a machine at all also needs a yes, unless the request named it.
