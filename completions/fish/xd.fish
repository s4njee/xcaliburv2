complete -c xd -s x -l exec -d 'run COMMAND for each file, on xdis\'s workers (ends at ;)' -r
complete -c xd -s X -l exec-batch -d 'run COMMAND once with every file: fd runs it, here' -r
complete -c xd -s j -l threads -d 'commands at once, over all workers [default: all workers\' slots]' -r
complete -c xd -l xd-files -d 'run for the paths in FILE (- is stdin), each ended by a NUL; no fd' -r
complete -c xd -l xd-hosts -d 'use these workers, with this many commands each' -r
complete -c xd -l xd-env -d 'pass VAR from here to remote commands (repeatable)' -r
complete -c xd -l progress -l xd-progress -d 'auto, always, never, or json: the suite\'s NDJSON events on stderr (docs/events.md)' -r
complete -c xd -l xd-local-only -d 'run plain fd'
complete -c xd -l xd-fresh -d 'do not resume an interrupted run'
complete -c xd -l xd-apply-deletes -d 'delete a file here when its remote command succeeded and deleted it (if unchanged)'
complete -c xd -l xd-dry-run -d 'print each command and where it may run, and run nothing'
complete -c xd -l xd-help -d 'show this help'
complete -c xd -l help-llm -d 'print how to use xd, written for a language model'
