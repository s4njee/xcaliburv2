# xnet

Read-only network monitoring and link diagnostics for xcalibur. The scaffold runs on Linux
without elevated privileges and reports one snapshot of receive and send rates for each
interface, including loopback. It uses two reads of `/proc/net/dev` one second apart.

```sh
cargo run --locked -p xnet
cargo run --locked -p xnet -- --json
cargo run --locked -p xnet -- --help
```

JSON is an array with `interface`, `receive_bytes_per_second`, and `send_bytes_per_second`
fields on each row. A missing baseline or a counter reset is reported as `null` for the
affected rate. A measured idle rate is `0`. Each interface is reported individually, so
the output has no combined total that could double-count traffic across virtual interfaces.

Per-process accounting and peer name lookup, `xnet test HOST`, `xnet test --hosts @lan`,
and `xnet path HOST` are planned. The reserved commands return exit 69 and send no traffic.
See the [project plan](plan.md) for milestones and dependencies.
