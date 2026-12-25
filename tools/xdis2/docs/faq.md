# Questions

**Why not HandBrake?**
If you have one computer, or a few files, do use it. xdis2 is for encoding one file on several computers.
[Coming from HandBrake](coming-from-handbrake.md) compares the two.

**Why not Av1an?**
[Av1an](https://github.com/rust-av/Av1an) also encodes in pieces, and fills one machine well. xdis2 adds the other
machines, a queue that survives restarts, and the checks that are needed when many computers make one file.
[Architecture](../ARCHITECTURE.md) says more.

**Is one machine enough?**
It works, with several pieces at once and the same checks. But most of what makes xdis2 worth its installation needs a
second one.

**Can I see where the pieces are joined?**
You should not. Every piece aims for the same constant quality, begins with a keyframe, and is cut at an exact frame.
Filters see the frames on both sides of a cut.

**Is a file from three machines the same as one from a single machine?**
Yes, as long as the settings are the same. All machines use the same encoder build, and the number of threads does not
change the result.

**What happens when I turn off a machine?**
Its unfinished chunks go to the others. You lose the minutes that they had run. When it comes back, it takes part again.

**And when I turn off the coordinator?**
The workers finish the chunks they have. The rest waits until it is back.

**Must I leave the terminal or the monitor open?**
No.

**Why not on the graphics card?**
Encoders on graphics cards are fast, and need clearly larger files for the same quality. If speed is what counts for
you, one graphics card is faster than all your processors, and you do not need xdis2.

**Why do all machines need the same type of processor?**
They share one set of tools, the runtime, which is built for one type. Different models, and AMD beside Intel, are fine.

**Does it run on macOS or Windows?**
Encoding needs Linux. On Windows, WSL2 is Linux enough. From a Mac you can watch and control the fleet with
`xdis2 monitor --on main`.

**Does it need a shared folder or a NAS?**
No. The coordinator sends each worker what it needs over ssh. If the workers do see your videos under the same path, it
can [use that](guides/machines.md#a-machine-that-sees-your-videos-itself).

**Can the coordinator be a small computer?**
Yes. Give it `slots = 0`, so that it encodes nothing. It still indexes the sources and joins the files, which needs a good
disk more than a fast processor.

**Can I change the settings of a title that is running?**
No. An episode keeps the settings that it was added with, so that all its pieces match. What a machine may use can be
[changed at any time](guides/limits.md).

**Does it change or delete my sources?**
Never.

**Why is it called xdis2?**
It is the second version of [xdis](../../xdis/README.md), and will take over that name.

---

[When something is wrong](troubleshooting.md) · [All pages](README.md)
