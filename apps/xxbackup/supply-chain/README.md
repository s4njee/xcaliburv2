# Who has looked at the libraries

`scripts/vet.sh` checks with [cargo-vet](https://mozilla.github.io/cargo-vet/) that every library in xxbackup's four
programs, in the version that `Cargo.lock` names, is in one of these lists:

| File | What |
|---|---|
| `imports.lock` | Reviews by Mozilla, Google, the Bytecode Alliance, ISRG and Zcash, copied from their public lists |
| `audits.toml` | Our own reviews. There are none yet |
| `config.toml` | Exemptions: **nobody we know of has reviewed these.** They were in use when the list began on 2026-12-26 |

So the check doesn't say that the libraries are safe. It says when a library or a version is new, so that a person looks
at it before it is in a release. cargo-deny checks for known holes and licenses, for the whole suite.

It runs every night and when this folder changes, not for every pull request of the suite.

## When it fails

A version changed, or a library is new. Install the tool with `cargo install --locked cargo-vet@0.10.5`, and then:

1. `scripts/vet.sh check` also fetches the newest reviews of others, which may settle it. Commit `imports.lock`.
2. `scripts/vet.sh suggest` lists what is left, and `scripts/vet.sh diff NAME OLD NEW` shows what changed.
3. If you have read it and it does nothing bad, `scripts/vet.sh certify NAME OLD NEW` writes that down with your name.
4. If you can't read it, `scripts/vet.sh add-exemption NAME VERSION` says so. Don't use `regenerate exemptions` for
   this: it lets everything through without a look.
