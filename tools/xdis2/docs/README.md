# xdis2 documentation

> [!IMPORTANT]
> xdis2 is in development, and you cannot set it up from a fresh copy of this repository yet: it needs a set of encoding
> tools that nothing downloads for you. [Status](../README.md#status) says what is missing.

## Start

- [README](../README.md): what xdis2 is, and whether it is for you.
- [Install, update and remove](install.md)
- [The first encode](../QUICKSTART.md): one episode, then a second computer, then a season.
- [Coming from HandBrake](coming-from-handbrake.md): its words and presets in xdis2.

## Do something

| You want to | Guide |
|---|---|
| Add a computer, change it or take it out | [Machines](guides/machines.md) |
| Work or play on a computer that encodes | [Use a machine while it encodes](guides/limits.md) |
| Pick tracks, and give files good names | [Titles and names](guides/titles.md) |
| Choose the quality or the size, crop, clean, keep HDR | [Quality, size and picture](guides/quality.md) |
| Turn picture subtitles into text, and correct them | [Subtitles](guides/subtitles.md) |
| Change the order, pause, or encode new files by themselves | [Queues and watch folders](guides/queues.md) |
| Watch it, or get a message when it is done | [The monitor](guides/monitor.md) |
| Check finished files, encode them again, see what it cost | [Finished files](guides/library.md) |
| Back up its records, or let another computer lead | [The coordinator](guides/coordinator.md) |

## Get help

- [When something is wrong](troubleshooting.md): by what you see, and by message.
- [Questions](faq.md)
- [Security and privacy](security.md): what it does on your machines, and what it sends.

## Look something up

- [Commands](reference/commands.md): every command and option.
- [xdis2.toml](reference/xdis2-toml.md): queues, profiles, folders to watch, tools and sensors.
- [hosts.toml](reference/hosts-toml.md): the machines, their limits, and settings by the clock.
- [Recipes and name patterns](reference/recipes.md): the settings of one title, and the names of its files.
- [Files, variables and exit codes](reference/files.md): what xdis2 keeps where, and what may be deleted.
- [Events](reference/events.md): the stream of everything that happens, for scripts.

## Understand it

- [Architecture](../ARCHITECTURE.md): how it works, why, and what else we could have done.
- [Words](glossary.md): chunk, slot, lease and the others, in one sentence each.

## Work on it

- [Contributing](../CONTRIBUTING.md): build it, test it, and find your way in the code.
- [Backlog](../backlog.md) and [documentation backlog](../backlog-docs.md): what is open.
- [Plan](../plan.md): the design, its decisions and the finished stories.
