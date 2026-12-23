# Folders for media players

`xs-helper serve` offers folders, read-only, to the devices you let in. A player finds the server by
its key, on your network or away from it. The player needs the `xs-access` library; no player uses it yet.

1. Say what to offer in `~/.config/xs/serve.toml`:

   ```toml
   [roots]
   movies = { path = "/mnt/films", kind = "movies", watch = true }
   tv     = { path = "/mnt/tv",    kind = "shows",  watch = true }
   ```

   With `watch`, players are told which folders changed. It does not work for a folder that is itself
   on a network drive.

2. Run `xs-helper serve`. A changed `serve.toml` needs a restart.

3. For each device, run `xs-helper pair movies tv` on the same computer as the same user, and scan or
   enter what it shows. The code works for one device, for 10 minutes. The device then reads the
   roots that you named, and no others.

Devices that paired are listed in `paired.toml` beside `serve.toml`. To shut one out, take its line out.
A connection that it has open goes on until it ends or the server is restarted.

`xs-helper find` lists the servers on your network. A server announces its computer's name and its
public key there; `serve --no-announce` stops that. The key alone lets nobody in.

A link in a root works if it stays in that root. One that leads out of it is refused.
