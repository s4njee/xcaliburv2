# Databases and containers

Files that a program is writing to are not a backup of it. `xxbackup backup --app` lets the
program's own tools write what it has into the snapshot, next to the files. In a plan the same
options go into `[[app]]` ([daemon](daemon.md)).

```text
xxbackup backup /etc --app postgres --app sqlite,file=/var/lib/app/data.db
xxbackup backup --app mysql,container=db,db=shop
xxbackup backup --app container,container=web,engine=podman
```

| Kind | What runs | What is in the snapshot |
|---|---|---|
| `postgres` | `pg_dumpall --globals-only`, and `pg_dump -Fc` for each database | `globals.sql` and `DATABASE.dump` |
| `mysql`, `mariadb` | `mariadb-dump`, or `mysqldump` if there is none, with `--single-transaction` | `DATABASE.sql` |
| `sqlite` | a copy with SQLite's backup function, in the temporary directory | the file, under its full path |
| `container` | `docker cp` or `podman cp` of each volume, while the container is paused | the files, under the paths they have in the container |

All of it is below `/xxbackup-apps/NAME`. `NAME` is `name=`, or the container, or the kind.
The options are `name`, `db` (more than once; without it all databases), `file` (more than once),
`container`, `engine`, `host`, `port`, `user` and `config`. In a plan `db` is `databases` and `file` is
`files`, and both are lists.

- **If a dump fails there is no snapshot**, also not of the files. Put a database into its own plan if
  the files should not wait for it.
- With `container=` the tools run inside the container, and take the user and password from the
  variables of the official images. They never show up in arguments.
- Otherwise the tools find passwords where they always do: `~/.pgpass`, or the option file of MySQL,
  which can also be given as `config=FILE`. Nobody is asked. The account has to be able to read
  everything, for PostgreSQL also the passwords of roles.
- Each database is from one moment, but two databases are not from the same one. Tables without
  transactions, such as MyISAM, are read as they are at that time.
- The dumps are not compressed by the tools, so that the next one shares what did not change.
- Only volumes of a container are in the backup. Folders of the computer that it uses are files like
  others. The container goes on when the last volume was read. If xxbackup is killed with `kill -9` or
  the power fails in between, it stays paused until `docker unpause`.
- A dry run asks no databases and stops no containers.
- Exclude the live files of a database from the same plan. They are of no use beside the dump.

## Restore

```text
xxbackup dump latest /xxbackup-apps/postgres/globals.sql | psql -d postgres
xxbackup dump latest /xxbackup-apps/postgres/shop.dump | pg_restore --create -d postgres
xxbackup dump latest /xxbackup-apps/mysql/shop.sql | mysql
xxbackup dump latest /xxbackup-apps/web/srv/data | docker cp - web:/srv/data
```

- `globals.sql` makes roles that a new server already has, such as its first one. Those errors do no harm.
- `mysql.sql` has the users and rights. Restore it only to a server of the same version.
- Stop whatever uses a SQLite database before you put the file back, and delete the `-wal` and `-shm`
  files beside it.
- `DATABASE` in a file name has `%2F` for a slash and `%25` for a percent sign.

`scripts/test-apps.sh` does all of this with real servers and compares checksums.
