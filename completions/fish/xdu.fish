complete -c xdu -s o -l output -d 'Write the scan to FILE in ncdu\'s format (- for stdout) and don\'t browse it' -r -F
complete -c xdu -s f -l from -d 'Browse a scan from FILE (- for stdin), as xdu -o or ncdu -o wrote it' -r -F
complete -c xdu -l exclude -d 'Don\'t enter what matches GLOB: a name, or a full path if it has a slash' -r
complete -c xdu -l threads -d 'Scanning threads (0: twice the CPUs, at most 32)' -r
complete -c xdu -l progress -d 'Show progress outside the browser; json writes events to stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xdu -l color -d 'Use colours: auto, always or never' -r
complete -c xdu -l cross-filesystems -d 'Scan other filesystems mounted below PATH too'
complete -c xdu -s r -l read-only -d 'Never trash or delete anything'
complete -c xdu -l apparent -d 'Start with file lengths instead of the space used on disk'
complete -c xdu -l help-llm -d 'Print this tool\'s page for language models'
complete -c xdu -s h -l help -d 'Print help'
complete -c xdu -s V -l version -d 'Print version'
