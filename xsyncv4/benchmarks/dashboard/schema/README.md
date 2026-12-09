# Dashboard data model, version 1

The page consumes the types in [`model.ts`](model.ts), never a harness's files or
column positions. [`validate.mjs`](validate.mjs) is the shared runtime contract:
adapters, the lab API, relay ingest/storage and the browser validate at their
boundaries. Unsupported `schemaVersion` values and malformed documents fail with
a field path. Additive optional metadata may be added within v1; changing a
required field's meaning or representation requires a new version and endpoint.
Presentation configuration has its own `version: 1` (see the dashboard README).

## Entities

| Entity | Contract |
| --- | --- |
| `State` | `schemaVersion: 1`, site settings, runners/hosts keyed by id, run/experiment indexes, events, telemetry and server start time |
| `Runner` | id, reachability, state/detail, current job, queue and measured queue counts, recent jobs, write budgets and optional host health |
| `CurrentJob` | id, experiment, kind/lane, start time, design, progress (`done`, `planned`, `valid`, `voided` measurements), metric definitions, cells, recent samples and comparisons |
| `RunIndex` | `schemaVersion: 1`, stable `key` (`group/experiment/run`), design, host/link ids, measured link rate (Mbps), configuration context, start/end, sample counts, arms/factor index and change stamp |
| `RunDetail` | the index with full arms/cells, named metric definitions, configuration metadata, sample rows and diagnostics |
| `Cell` | opaque id, arbitrary string factors, optional named measurements describing the cell (for example corpus bytes) |
| `Arm` | public name, optional tool id, JSON parameters; no required tool names |
| `Design` | primary metric id, nullable control arm/delta and JSON parameters; pairing is not inferred |
| `Sample` | unique id, cell/arm references, nullable block/attempt/position/time/revision, valid flag and void reason, control flag, all declared named measurements |
| `ExperimentDetail` | `schemaVersion: 1`, identity, definitions/cells, comparisons, absolutes and optional report text |
| `Comparison` | cell, arm/control, metric, primary flag, nullable block count, measured ratio, measured low/high interval, verdict and optional design kind |
| `Absolute` | cell/arm/metric, nullable block count, measured value and interval |
| `DashEvent` | UTC, kind, text, nullable runner (`driver`) and run identifiers |
| `Telemetry` | runner/source ids, metric definitions, measured link rate and UTC points of named measurements |

UTC fields are Unix seconds. A run's `ended` is an actual finish time, not its
last sample's start. Nullable identifiers/timestamps/count metadata are unknown;
they are not fabricated to make a row look complete. Sample counts (`valid`,
`voided`, `sampleCount`) describe the rows present and must agree. Queued plans
have zero rows and unknown start/end. Keys/cell ids identify data; the page uses
explicit factors rather than decoding an id. `stamp` changes whenever relevant
source content changes, including corrected measurements at the same row count.

## Measurements and metric metadata

Every measurement is one of:

```json
{"value": 0, "reason": null}
```

```json
{"value": null, "reason": "interface byte counters were not collected"}
```

A known value must be finite with `reason: null`. Missing, unsupported, invalid or
uncomputable readings have `value: null` and a nonempty reason. Zero is a real
recorded number. Every sample contains an entry for every declared metric. A
metric definition has `label`, `unit`, `higherIsBetter` and `reason`; unknown units
or improvement direction are null with an explanation. A descriptive quantity
such as corpus size has no improvement direction. The page uses an em dash and
the reason, omits missing chart points, and retains reason columns in CSV/JSON.

Canonical quantities include `duration`, `settledDuration`, `flushDuration` in
seconds; `clientCpu`/`peerCpu` in CPU seconds; `clientMemory`/`peerMemory` in MiB;
`throughput`/`wireRate` in decimal Gb/s; `fileRate` in files/s; `bytes`/`wireBytes`
in bytes; `wireRatio`/`compressionRatio` as dimensionless ratios; and live
`receiveRate`/`sendRate` in Mbps. Adapters can declare other ids/units without page
changes. Site settings may override display labels/units and multiply values by
an explicit scale; they do not alter the source quantities or CSV units.

Comparisons display the ratio supplied by the analysis (candidate/control, with
improvement determined by metric direction). An adapter must not invent an
interval, a paired block or a verdict from raw timings. Missing intervals remain
null with a reason; sample medians in the Runs view are descriptive summaries.

## XS lab adapter

[`adapters/xs-lab/index.mjs`](../adapters/xs-lab/index.mjs) owns the harness boundary:
`plan.json`, `status.json`, `run.json`, `samples.jsonl`, probe messages, analysis
and older root JSON archives. Native field names and cell-id parsing stay here.

| Native input | Canonical output |
| --- | --- |
| `wall_s` / archived `wall_seconds` | `duration` |
| `durable_s`, `sync_s` | `settledDuration`, `flushDuration` |
| client/peer `user_seconds` + `system_seconds` | `clientCpu`, `peerCpu` (both readings required) |
| `max_rss_bytes` | memory in MiB |
| `corpus_bytes`, `corpus_files` | `bytes`, `files` |
| corpus size / declared primary time | `throughput`, `fileRate`; no fallback to another time |
| sender TX bytes, else receiver RX bytes | `wireBytes` and derived wire quantities |
| analysis `ratio`, `lo`, `hi`, `n_blocks` | measured ratio/interval, nullable blocks |
| probe `rx_bps`, `tx_bps` | `receiveRate`, `sendRate` divided by 1,000,000 |

Historical wire zeros are ambiguous: older producers wrote zero when counters
were unavailable. Only positive endpoint counters or an explicit
`wire.available: true` establish a measured value. New producers should provide
that availability flag when recording genuine zero counters. This avoids making
old runs falsely look like they transferred no bytes. Invalid samples and their
reasons are retained. Explicit archive warmups are excluded with a diagnostic.
An incomplete final JSONL record waits for the writer; malformed complete lines
fail validation instead of disappearing silently.

Audit every stored run, including queued plans and older archives:

```sh
pnpm schema:audit
node adapters/cli.mjs audit /absolute/path/to/results
```

The audit prints run/sample/queued/error counts and exits nonzero on any error.
The Runs index lists runs that have samples; queued plans are still audited.

## Hyperfine adapter and a second project

[`adapters/hyperfine.mjs`](../adapters/hyperfine.mjs) supports stable Hyperfine 1.x
JSON (`times`, `exit_codes`, parameter strings) and the explicit `schema_version:
2` measurement format (quantity objects and parameter `value` objects). Format
references: [1.19 export](https://github.com/sharkdp/hyperfine/blob/v1.19.0/src/export/json.rs),
[versioned export](https://github.com/sharkdp/hyperfine/blob/master/src/export/json.rs),
[measurement quantities](https://github.com/sharkdp/hyperfine/blob/master/src/benchmark/measurement.rs).
Both formats have synthetic, clearly labelled fixtures in `test/fixtures/`.

```sh
# From benchmarks/dashboard. This is synthetic fixture data, not a performance claim.
node adapters/cli.mjs hyperfine test/fixtures/hyperfine-v1.json \
  --key example/commands/fixture --arms baseline,candidate --control baseline \
  --output /tmp/dashboard-example.json
node adapters/cli.mjs validate /tmp/dashboard-example.json
pnpm build
XSDASH_RUNS_FILE=/tmp/dashboard-example.json \
  XSDASH_SITE_FILE="$PWD/examples/site.atlas.json" \
  XSDASH_RELAY_FILE=/dev/null XSDASH_PORT=8790 pnpm server
# Open http://127.0.0.1:8790/#runs/example/commands/fixture
```

`XSDASH_RUNS_FILE` accepts one canonical run or an array and disables the XS
collector. The server indexes that file and reloads it each minute. All metric
choices, factors, medians and downloads use the same page build. Without a
control arm, the page selects absolute scale and disables relative scale. Exit
failures are void; missing exit status is explicitly unverified. Hyperfine 1.x
aggregate CPU means stay in configuration metadata and cannot become invented
per-sample readings. No timestamps, network counters, paired blocks or statistical
comparisons are inferred. Full command strings and environment metadata are not
copied; `--arms` supplies public labels (otherwise custom result names or
`command-N` are used).

To add an adapter, produce `RunDetail`/`ExperimentDetail`/`State` using the shared
types and validators, declare each metric's quantity/unit/direction, and fill
missing sample metrics explicitly. Test unsupported formats, true zeros,
unavailable readings, validity and unit conversions. The generic imported-run
catalog is one entry point; live adapters should emit the envelopes below.
Allowlist publishing/dry runs are BS-03; additional format/CI coverage is BS-15.

## Versioned read API and relay compatibility

| Route | Response |
| --- | --- |
| `GET /api/v1/state` | `State` |
| `GET /api/v1/run?key=GROUP/EXPERIMENT/RUN` | `RunDetail` |
| `GET /api/v1/experiment?group=GROUP&name=NAME` | `ExperimentDetail` |
| `/ws/v1` | versioned envelopes: initial state, incremental update, event |

```json
{"schemaVersion":1,"type":"update","message":{"type":"runs","runs":[]}}
```

Updates include `site`, `runner`, `host`, `results`, `runs` and `telemetry`; see
`Envelope`/`Update` in `model.ts`. Invalid source data returns HTTP 422 or closes
an initial socket; invalid browser messages show `invalid data` while retaining
the last good state. A missing document returns 404 (503 if the relay has no v1
feed yet). Logs contain the local field-level cause.

Legacy `/api/state`, `/api/run`, `/api/experiment` and `/ws` remain for older
clients. The source sends legacy records plus a separate validated `model` to
new relays. An old relay continues to serve legacy clients; normalized document
pushes are only marked delivered when the relay acknowledges schema v1.
Deploy both the source and Worker to switch the hosted page to the v1 endpoints.

Canonical documents use gzip/base64 in signed JSON ingest and gzip byte arrays
in Durable Object storage; API readers receive ordinary explicit JSON. Scrubbing
happens before compression. Entire schema batches validate before mutation; run
keys must match their document. The full retained state is compressed too.
The codec rejects documents over 120 KiB compressed to leave storage overhead;
arbitrary larger-run chunking remains BS-18. Historical raw run storage remains
available to older clients. Changing the data model does not complete the
separate allowlist-publishing or report-engine stories.

## Live series declarations

A `Telemetry` source can optionally include a physical `host` id, a source/device
`label`, a positive `staleAfter` interval in seconds, and `charts`. Each chart is
`{metric, series: [metric ids], axis}`: the primary `metric` supplies the headline
reading/unit, while `series` supplies its traces. Every id must have a definition;
traces must have the same native unit as the primary quantity. Each metric can
have at most one chart in a source. Without chart metadata, every defined metric
is offered individually with an automatic axis. This preserves older v1 feeds.

For example, this adapter function is sufficient to add a power source. The page
has no knowledge of `packagePower` or watts:

```js
function powerSeries(runner, host, utc, watts) {
  return {
    runner, host, source: `power:${host}`, label: 'Package sensor', staleAfter: 15,
    definitions: { packagePower: {
      label: 'Package power', unit: 'W', higherIsBetter: null,
      reason: 'observed workload activity is descriptive'
    } },
    charts: [{ metric: 'packagePower', series: ['packagePower'],
      axis: { mode: 'fixed', min: 0, max: 80 } }],
    linkRate: { value: null, reason: 'not a network measurement' },
    points: [{ utc, metrics: { packagePower: {
      value: watts, reason: watts === null ? 'power sensor unavailable' : null
    } } }]
  };
}
// In a collector's JSONL stdout:
// {type: 'telemetry', series: powerSeries('runner-id', 'host-id', utc, watts)}
```

`schema/telemetry.mjs` validates the axis policies, supplies legacy chart defaults,
and merges history in a bounded 90-second window. Equal UTC values replace a
prior point (including a correction to null); late points are sorted and old
points expire. A change in metric ids/units resets the window to avoid mixing
quantities. Every point must explicitly include every declared metric. Null
readings make gaps, and stale sources retain history while their current value
becomes unavailable. Native XS host readings go through
`adapters/xs-lab/telemetry.mjs`; unit/rate calculations do not live in the page.

CPU/disk counter interpretation follows the kernel's
[/proc documentation](https://docs.kernel.org/filesystems/proc.html) and
[I/O statistics fields](https://docs.kernel.org/admin-guide/iostats.html).
Counter resets, nonpositive intervals and first samples remain unavailable with
a reason. CPU busy is aggregate percentage, not a percentage summed over cores.
Write throughput uses 512-byte accounting sectors and the probe's monotonic
interval; it describes each device separately, without pooling storage layers.
