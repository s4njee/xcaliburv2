complete -c xon -l put -d 'Copy a regular file into the run directory using its basename (repeatable)' -r -F
complete -c xon -l check -d 'Show the installed tool paths and versions' -r
complete -c xon -l progress -d 'Choose when to report job progress' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xon -l prefix -d 'Stream interleaved lines with a host label'
complete -c xon -s n -l dry-run -d 'Print the selected hosts and operation without running it'
complete -c xon -s q -l quiet -d 'Suppress the summary when every host succeeds'
complete -c xon -s v -l verbose -d 'Report staging and completion as each host finishes'
complete -c xon -l help-llm -d 'Print this tool\'s page for language models'
complete -c xon -s h -l help -d 'Print help'
complete -c xon -s V -l version -d 'Print version'
