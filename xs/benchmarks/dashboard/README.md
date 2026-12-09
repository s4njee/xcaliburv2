# xs bench dashboard

A live view of the benchmark runners: what each is running, its samples as they
land, a per-second link-speed readout, host load and disk, the queue, events,
and every analysed experiment's ratios and verdicts.

The collector requires Python 3.11 or newer (`tomllib`); its `python3` must be on
the server's `PATH`.

```sh
pnpm install
pnpm dev            # Vite on http://127.0.0.1:5174, with the feed server beside it
```

`collector.py` probes each runner's host over SSH (read-only: it reads the
files `runner.py` and `agent.py` write) and samples link interfaces once a
second. `server/index.mjs` keeps the latest state, serves it to browsers over a
WebSocket on 127.0.0.1:8787, and serves analysed results from
`benchmarks/results`. Nothing listens on anything but this machine's loopback.

## Site configuration

`site.json` contains the public presentation settings. The lab server loads it on
startup, checks it every two seconds, and sends changes through the existing feed
and relay. Renaming a link, changing colours or reordering runners needs no build,
browser refresh or Worker deployment. Invalid edits log a field-specific error and
keep the last valid configuration; an invalid configuration on startup stops the
server. Restart the server once when installing this feature.

Use another file with an absolute path, independent of the working directory:

```sh
XSDASH_SITE_FILE="$PWD/examples/site.atlas.json" pnpm server
```

The example describes another lab with different branding, runner order, view
names, colours, and default measures. It uses the same page build. Runner, host,
link and arm ids must match the ids in that lab's feed. Site configuration changes
presentation; connection details and the collector's host topology still belong
in `benchmarks/lab/hosts.toml`. The versioned data model and adapter setup are documented in [schema/README.md](schema/README.md).

| Setting | Meaning |
| --- | --- |
| `version` | `1` |
| `title`, `brand.text`, `brand.mark` | Browser title, header text and favicon character |
| `runners` | Ordered `{id, title, description?}` entries; unlisted runners follow them with a generic title |
| `hosts`, `links` | Maps from data ids to display names, also used in cells, run headers and filters; unknown ids display as themselves |
| `views` | Ordered `{id, label, metric?}` entries; omission disables a view, including its deep link; an unavailable view falls back to the first enabled view |
| `metrics` | Metric metadata: `{label, unit, scale}`; `scale` multiplies the existing metric value, so changing seconds to milliseconds requires `unit: "ms", scale: 1000` |
| `colors` | `accent`, `accentDark`, `secondary`, `control`, a non-empty fallback `palette`, and `arms`/`directions` colour maps; colours use `#rrggbb` |
| `ink` | Whether to enable the ink background in dark themes, subject to reduced motion and GPU support |
| `report` | Options for the existing throughput report (required only when `tengig` is enabled) |

Supported views and lead metrics:

- `threejs`: the living lab, with no lead metric. Machines and storage endpoints
  surround clickable transfer arcs. Particles follow fresh interface receive/send
  rates and the runner's active cell; idle, stale, paused and disconnected sources
  stop emitting. Blue rings count valid samples against the plan; pink marks count
  invalid attempts separately. Host rings show CPU, temperature and dirty memory,
  while amber bars show individual device writes. Interface and device activity
  are aggregate observations, not per-file events or experiment-attributed I/O.
  Select a machine or connection to inspect readings and experiment details.
  The Three.js scene loads on demand, sleeps offscreen, respects reduced motion,
  and includes pause/resume and camera reset. The ink background pauses in this view.
  The page's **Living lab / Experiment constellation** switch opens a second,
  independently lazy-loaded scene at `#threejs/constellation`. Select a campaign
  to see its actual decision graph: running nodes pulse, decided nodes solidify,
  chosen branches glow green, excluded paths are dashed rose, and future branches
  remain faint. Click a node or use the experiment list for its question,
  progress, recorded decision, branch conditions and available source runs.
  `#threejs/constellation/<campaign>/<node>` links directly to a selection.
  Activity requires an exact run-id match and fresh runner status; stale or
  disconnected feeds stop pulses. Replicates outside the start paths are shown
  separately without invented connections. The experiment list and inspector
  also work without WebGL, and both scenes sleep when hidden.
- `live`: any named metric declared in `metrics`. The interface defaults are
  `networkRate` (the larger of receive/send), `receiveRate`, and `sendRate`, in Mbps.
  Label, unit, scale and optional axis policy apply to the value and chart.
  For Gb/s use `scale: 0.001`. See Live metrics below for host sensors and adapters.
- `results`: any named metric declared in `metrics` (for example `settledDuration` or `duration`).
  The selected metric's analysed comparisons and absolute values are shown;
  a missing analysis is explicitly empty. The relay publishes the available
  analysed metrics so this selection can change without a deploy.
- `runs`: any named metric declared in `metrics` (for example `throughput`, `duration`, `clientMemory` or `wireRatio`).
  This selects the default measure; visitors can still choose another. Memory is
  measured in MiB and `wireRatio` is the wire/corpus byte ratio before scaling.
- `tengig`: `throughput`. This remains the existing throughput report, with its run
  group, minimum link speed, two hosts, comparison arms, compression levels,
  corpus selection and reference lines supplied by `report`.
- `events`: no lead metric.

`colors.arms` maps an arm id to a colour. `colors.directions` accepts `rx` and
`tx` for the live chart and `sender>receiver` for report series. Unknown arms and
directions use the palette; a control arm falls back to `colors.control`.

The current report's copy lives in `content/tengig.html`; `report.contentFile`
resolves relative to the selected site file, must stay inside its directory, and
reloads along with the settings. The existing chart mount ids must be retained.
Only inert report markup is rendered. These are still the existing report's
charts and layout; Markdown reports and data-bound prose belong to BS-04.

Site settings and report copy are public: they are included in `/api/state` and
sent to every viewer. Keep SSH addresses, credentials and local paths in the
private collector and relay settings. `contentFile` itself is not published.

Run configuration, adapter/schema, versioned API and relay checks with `pnpm test`.
Audit all stored runs with `pnpm schema:audit`. See [schema/README.md](schema/README.md)
for entities, null reasons, metric units, API versions and a runnable Hyperfine import.
`pnpm build` runs TypeScript validation and builds the page. The test server can
disable collection with `XSDASH_NO_COLLECTOR=1`, select an isolated results tree
with `XSDASH_RESULTS`, and use `XSDASH_PORT=0` for an available loopback port.

## Live metrics

Each runner's live strip now has a **Live metric** selector. It lists the adapter's
metrics and their physical host/device. Choosing a quantity updates its value,
unit, trace labels and axis together. Link speed remains the default. A selection
stays on that host/metric while new samples arrive. Source gaps remain gaps;
missing or stale readings show `—` with a reason, rather than a zero. The last
90 seconds are retained in the state, feed and relay reconnect snapshot.

The XS adapter uses the existing read-only `lab/probe.py snapshot` alongside
runner/host health, in the same SSH request. It supplies:

| Metric | Quantity | Default axis |
| --- | --- | --- |
| `cpuBusy` | Aggregate CPU busy percentage, from two Linux counter snapshots; excludes idle and I/O wait | Fixed 0–100% |
| `temperature` | Highest reported Linux thermal-zone reading, °C (not necessarily a CPU sensor) | Auto |
| `dirtyBytes` | Linux `Dirty` memory, stored as bytes and displayed in MiB | Auto from zero |
| `load` | Host one-minute load average, including on macOS | Auto from zero |
| `diskWriteRate` | Per whole-device write activity from sector deltas, MiB/s | Auto from zero |
| `networkRate`, `receiveRate`, `sendRate` | Existing interface rates, Mbps | Stepped |

A host without the corresponding counters/sensors reports an explicit reason.
CPU/device rates need two snapshots and restart that baseline after a host is
unreachable. Host snapshots default to five seconds; interface rates remain
one second. Aliases for multiple storage roots share one physical-host sensor
source, and endpoint readings appear on all runners whose links use that host.
No power readings are inferred; an adapter with a real power source can declare
watts through the same interface.

`views[].metric` for `live` can name any configured metric. Existing
`metrics.<id>.label`, `unit` and `scale` apply to the live figure and chart; the
optional `axis` overrides the adapter's policy. Axis limits/steps use **native**
units, before display scaling. For example:

```json
"dirtyBytes": {
  "label": "Dirty memory", "unit": "MiB", "scale": 0.00000095367431640625,
  "axis": { "mode": "stepped", "min": 0, "steps": [16777216, 67108864, 268435456] }
}
```

Axis policies are `{mode: "fixed", min, max}`, `{mode: "stepped", steps, min?}`
and `{mode: "auto", min?}`. Fixed axes retain the declared bounds. Stepped axes
choose the smallest listed ceiling at or above the measured peak (so a 1 Gb/s link
peaking just under 1000 Mbps keeps the 1 g ceiling instead of jumping to 2.5 g),
and expand past the last step only when the peak exceeds it. Their labels are the
top three listed tiers, drawn with a little headroom above the ceiling because the
renderer drops labels that land exactly on the axis bounds. Auto axes follow the
visible measurements.
All-null/zero windows still have a usable axis and do not invent data points.

To add a live metric, write an adapter that emits `type: "telemetry"` messages with
canonical `series` data, metric definitions and optional chart declarations;
then configure its display metadata/default. No page code is needed. The server
merges incoming points by UTC. Adapters may send one point or a history window.
A custom collector command is selected as a JSON argv array, executed without a
shell (`XSDASH_COLLECTOR_ARGV`); stdout is the JSONL feed and stderr is for logs.
The [schema guide](schema/README.md#live-series-declarations) documents the payload.

A runnable **synthetic** example adds package power, CPU, temperature and dirty
memory, including gaps and all three axis policies:

```sh
pnpm build
mkdir -p /tmp/xsdash-metrics-results
XSDASH_COLLECTOR_ARGV='["node","examples/live-metrics.mjs"]' \
  XSDASH_SITE_FILE="$PWD/examples/site.metrics.json" \
  XSDASH_RESULTS=/tmp/xsdash-metrics-results XSDASH_RELAY_FILE=/dev/null \
  XSDASH_PORT=8790 pnpm server
# Open http://127.0.0.1:8790/ and choose a live metric.
```

The example contacts no lab hosts and pushes nothing to the relay. To publish the
new live metrics, deploy the updated Worker/frontend and restart the source. Until
the Worker acknowledges `x-dashboard-live-metrics: 1`, the source retains its
network-only public model for compatibility with the previous hosted page. Local
v1 APIs and WebSockets expose all metrics immediately.

## dashboard.mk7s.dev

`relay/` is a Cloudflare Worker with one Durable Object. The Mac's server
**pushes** to it (`POST /ingest`, HMAC-signed with a shared secret, timestamped
to refuse replays); browsers read from it. Nothing at Cloudflare can connect to
the Mac or to any lab host. Every browser request must carry a Cloudflare
Access login, which the Worker verifies itself as well, so a gap in the Access
configuration fails closed.

One-time setup:

1. `wrangler login`.
2. In Cloudflare Zero Trust, Access → Applications, add a self-hosted
   application for `dashboard.mk7s.dev` with an Allow policy for your email.
   Note the **team domain** (`TEAM.cloudflareaccess.com`) and the
   application's **audience (AUD) tag**, and put both in `relay/wrangler.jsonc`.
3. Add a second self-hosted application for `dashboard.mk7s.dev/ingest` with a
   **Bypass** policy for Everyone: the Mac signs its pushes instead.
4. `pnpm build`, then `cd relay && wrangler deploy`.
5. `relay/setup-secret.sh`: makes the shared secret, stores it in the Worker
   and in `~/.config/xsdash/relay.json` (mode 600, outside the repository).
6. Restart the Mac's server (`pnpm dev` or `pnpm start`); it logs
   `relay: pushing to https://dashboard.mk7s.dev/ingest`.

The source batches live updates to the relay every 1.5 seconds, about 57,600
push requests per day while data is arriving. Page visits and changed result,
run and analysis documents add requests separately.

The relay keeps the latest state, about 90 s of link speed, and each analysed
experiment's ratios. Without `relay.json` the server pushes nothing.

## Daily Analysis

The Analysis view follows Live. Every morning at 4am on the lab server's clock
(mars runs US/Central), the server writes a report covering the 24 hours that
ended at 4am. It collects partial runs from the drivers before reading evidence,
so ongoing experiments are included. Credentials use the existing `~/.config/xsdash/anthropic.json`.
The model is pinned to `claude-fable-5-1`; there is no model fallback.
To get a report before the next 4am, `touch benchmarks/results/analysis/RUN_NOW`
on the lab server: within a minute it reports on the 24 hours up to that moment,
removes the file, and the 4am schedule carries on.

Each report opens with a commentary on the day: a headline and a few paragraphs
on the most interesting insights across all of that day's experiments.

After the readout, "What we changed and why" summarises the entries of the
repository's `development.md` dated within the window (by day on the lab
server's clock): what the measurements showed that called for each change, and
how the window's data bears on it. With no entries in the window it says "No
development changes were made in the past 24 hours." The server reads
`../../development.md` from the dashboard, or `XSDASH_DEVELOPMENT_FILE`; the log
is kept on the Mac, and a launch agent there copies it to mars every hour (see
the lab README).

Reports include window-only matched-block median speedups, durations, delivered
throughput, CPU time, invalid sample counts, limitations, and links to source
runs. The model chooses up to six HoloCharts from measured comparison candidates;
it cannot supply chart values or executable chart code. Incomplete comparisons
are labelled as screening evidence rather than statistical significance.

The schedule, report history and retry state persist in
`benchmarks/results/analysis/reports.json`. Generation failures retry after five
minutes without replacing the last good report. The live feed carries the latest report and a compact index of every saved window.
Full reports are archived separately at Cloudflare and retained locally without
a rolling deletion limit. `/api/analysis?window=ID` returns one selected report.
The calendar filters by local window start date; the dropdown selects a window.
Latest follows new reports automatically, while an explicitly selected older
window stays selected as live data updates.
No-data windows are recorded explicitly without an unnecessary API call. After
downtime the next report covers the latest complete 4am-to-4am day, rather than inventing
reports for unobserved periods. The lab server must remain running for new
reports; Cloudflare retains published reports when it is offline.

Analysis also derives a speedup heatmap for each experiment, up to three recorded
worker/stream scaling curves, and up to three CPU-efficiency plots. Heatmap
colours use log2 speed versus that experiment's control, so 2× and 0.5× are equally
far from neutral. Missing matched blocks stay blank. CPU plots normalize client
CPU seconds by corpus GiB and separate different client machines. Scaling plots
require explicit counts and matching fingerprints for all other settings and
binary revisions; variant names never imply a count. Connections join recorded
points only. Fewer than five blocks are marked preliminary. Every chart has a
plain-language takeaway, sample counts on hover and a source-table link.
