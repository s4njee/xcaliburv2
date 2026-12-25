# Words

| Word | Meaning | More |
|---|---|---|
| **Agent** | The part of xdis2 that runs on a machine and does its chunks | [Architecture](../ARCHITECTURE.md#one-coordinator) |
| **Chunk** | A range of frames of one file, usually 100 seconds, encoded at once on one machine. Some pages say *piece of a video* | [Cutting a video](../ARCHITECTURE.md#cutting-a-video) |
| **Coordinator** | The computer with your videos, and the program there that leads the others | [The coordinator](guides/coordinator.md) |
| **CRF** | The number for the quality: lower is better and larger | [Quality](guides/quality.md) |
| **Drain** | A machine finishes its chunks and gets no new ones | [Machines in use](guides/limits.md#pause-or-drain) |
| **Fleet** | All machines that encode together | [Machines](guides/machines.md) |
| **Index** | A list of where each frame of a source is, made once | [Where the cut is](../ARCHITECTURE.md#where-the-cut-is) |
| **Job** | One source that becomes one finished file. Its number is in `xdis2 job list` | [Queues](guides/queues.md) |
| **Lease** | The numbered right of one machine to do one chunk. A result under an old number is refused | [Leases](../ARCHITECTURE.md#leases) |
| **Ledger** | The file in which the coordinator records everything | [The ledger](guides/coordinator.md#the-ledger) |
| **Open** | An episode in progress, which may get slots | [How many episodes at once](guides/queues.md#how-many-episodes-at-once) |
| **Piece** | The part of a source that is copied to a machine for one chunk | [Moving bytes](../ARCHITECTURE.md#moving-bytes) |
| **Profile** | Settings with a name, in `xdis2.toml` | [Reference](reference/xdis2-toml.md#profilename) |
| **Publish** | A finished, checked file gets its name in the output folder | [Publishing](../ARCHITECTURE.md#publishing) |
| **QTGMC** | The filter that turns interlaced video into full pictures | [Picture settings](guides/quality.md#picture-settings) |
| **Queue** | An ordered list of jobs with a priority and a share of the machines | [Queues](guides/queues.md) |
| **Recipe** | A small file with what is special about one title | [Recipes](reference/recipes.md) |
| **Runtime** | The set of encoding tools, the same on every machine | [Install](install.md#2-install-the-runtime) |
| **Scratch folder** | Where a machine keeps its work files | [Files](reference/files.md#on-every-machine) |
| **Slot** | Room for one chunk on a machine | [How many slots](guides/limits.md#how-many-slots) |
| **Title** | What you add at once: a film, a season or a show | [Titles](guides/titles.md) |
| **VMAF** | A score from 0 to 100 for how close a picture looks to its source | [Quality](guides/quality.md#choose-with-your-own-eyes) |
| **Worker** | A machine that encodes for the coordinator | [Machines](guides/machines.md) |

---

[All pages](README.md)
