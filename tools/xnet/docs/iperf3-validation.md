# XNET-2: validation against iperf3

Date: 2026-12-15.

The acceptance criterion is: *throughput agrees with `iperf3` within 5% on the same idle
link*. This records how it was measured and the result.

## Environment and why a shaped link

- macOS arm64 host running Docker; Linux guest `7.0.14-linuxkit`, arm64, 10 CPUs.
- Test binaries: `xnet` built with `cargo build --release -p xnet`; `iperf3` 3.18 from
  Debian trixie (`rust:1-slim-trixie` container).
- The host was not idle at the CPU level (macOS load average was around 67 on 10 cores).
  An unshaped loopback at 100+ Gbit/s is CPU-bound on such a host, and both tools varied
  from 26 to 280 Gbit/s between runs, so it cannot test the wire-rate measurement itself.
- To measure on an **idle link** below CPU saturation, loopback in the private container was
  given a fixed 5 Gbit/s token-bucket shaper:

  ```sh
  tc qdisc replace dev lo root tbf rate 5gbit burst 2mbit latency 20ms
  ```

  Both tools then ran against the same `127.0.0.1` endpoint and the same qdisc. No other
  traffic ran in the container during the comparisons.

## Commands

`xnet` release binary, default ten-second test (four 2.5 s phases: download/upload with
one stream, then download/upload with four streams):

```sh
/target/release/xnet test localhost --json
```

`iperf3` server and the four matching 10-second reference runs:

```sh
iperf3 -s -D
iperf3 -c 127.0.0.1 -t 10 -P 1       # upload, one stream
iperf3 -c 127.0.0.1 -t 10 -P 1 -R    # download, one stream
iperf3 -c 127.0.0.1 -t 10 -P 4       # upload, four streams (SUM receiver)
iperf3 -c 127.0.0.1 -t 10 -P 4 -R    # download, four streams (SUM receiver)
```

## Measured throughput (Gbit/s)

| Tool / run | Download 1 stream | Upload 1 stream | Download 4 streams | Upload 4 streams |
|---|---:|---:|---:|---:|
| xnet run 1 | 4.993 | 4.993 | 4.991 | 4.991 |
| xnet run 2 | 4.990 | 4.993 | 4.993 | 4.993 |
| xnet run 3 | 4.992 | 4.992 | 4.993 | 4.993 |
| iperf3 (10 s, P1/P4, forward/reverse) | 4.99 | 4.99 | 4.99 | 4.99 |

Across the three default-duration xnet runs and all four phases (12 phase results), xnet
measured **4.990–4.993 Gbit/s**; iperf3 measured **4.99 Gbit/s** in every direction and
stream count. The largest difference is **≤ 0.1%**, well inside the required 5%.

A longer single-stream xnet run (`--streams 1 --duration 40`, 20 s per direction) also
measured 4.983 Gbit/s down and 4.990 Gbit/s up on the same shaped link, confirming there is
no short-phase bias.

## What changed after the first comparison

The first debug-build loopback comparison was 26–60 Gbit/s for xnet against 94–100 Gbit/s
for iperf3. Raising the data-stream copy buffer from 64 KiB to 256 KiB
(`STREAM_CHUNK` in `src/linktest.rs`) reduced syscall overhead and brought the release build
to the link rate. The final validation above uses that build and the default 10-second CLI
run.
