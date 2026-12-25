complete -c xt -s x -d 'Start the command arguments (equivalent to --)' -r
complete -c xt -s k -l timeout -d 'Stop the command after this duration' -r
complete -c xt -l grace -d 'Time between sending TERM and KILL' -r
complete -c xt -l count -d 'Stop after launching N runs' -r
complete -c xt -l until -d 'Stop launching repeat runs at this time' -r
complete -c xt -l notify -d 'Notify the desktop or an ntfy topic (use --notify=TARGET)' -r
complete -c xt -l progress -d 'Choose the progress display' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xt -l color -d 'Choose when to use color' -r
complete -c xt -l awake -d 'Exclude suspended time from duration timers'
complete -c xt -l skip-missed -d 'Skip an absolute timer missed during suspend or a clock jump'
complete -c xt -s y -l yes -d 'Run a timer more than 24 hours away without an interactive prompt'
complete -c xt -l overlap -d 'Launch repeat runs even when another run is active'
complete -c xt -l diff -d 'Watch output and highlight changes between runs'
complete -c xt -l exit-on-change -d 'Stop the watch when output changes'
complete -c xt -l exit-on-success -d 'Stop the watch after a successful run'
complete -c xt -l restart -d 'Restart a file-triggered command on another change'
complete -c xt -l all -d 'Include paths ignored by .gitignore'
complete -c xt -l detach -d 'Hand a one-shot job to the user service manager'
complete -c xt -s n -d 'Notify the desktop when the command ends'
complete -c xt -l dry-run -d 'Show what would run'
complete -c xt -s q -l quiet -d 'Suppress informational messages'
complete -c xt -s v -l verbose -d 'Report starts and skipped runs'
complete -c xt -l help-llm -d 'Print this tool\'s page for language models'
complete -c xt -s h -l help -d 'Print help'
complete -c xt -s V -l version -d 'Print version'
