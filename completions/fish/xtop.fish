complete -c xtop -l interval -d 'Sampling interval: 0.5, 1, 2, or 5 (default: 1)' -r
complete -c xtop -l interface -d 'Network interface (default: automatic selection)' -r
complete -c xtop -l host -d 'Watch another machine, over ssh or xsh' -r
complete -c xtop -l hosts -d 'Show a panel for each machine: all, or names and @groups from hosts.toml, as in apollo,@gpu' -r
complete -c xtop -l sample -d 'Write samples for another xtop to stdout until stdin ends: full, or host for the machine\'s totals' -r
complete -c xtop -l btop-theme -d 'Import a btop .theme file' -r
complete -c xtop -l theme -d 'Initial theme (default: xtop, or YAML preference)' -r
complete -c xtop -l config -d 'Settings/theme YAML (default: ~/.config/xcalibur/xtop.yaml, or ~/.config/xtop/config.yaml while only that exists)' -r
complete -c xtop -l layout -d 'auto, compact, processes, or a saved layout (default: auto)' -r
complete -c xtop -l filter -d 'Start with this process filter, as after /' -r
complete -c xtop -l color -d 'auto, rgb, indexed, or never (default: auto)' -r
complete -c xtop -l fixture -d 'Display deterministic sample data instead of live metrics'
complete -c xtop -l json -d 'Print one reading as JSON, then exit; --filter chooses processes'
complete -c xtop -l diagnose -d 'Say what xtop can read here and what that costs, then exit'
complete -c xtop -l debug -d 'Show in the footer what each part of a sample costs'
complete -c xtop -l list-themes -d 'List bundled and configured themes'
complete -c xtop -l no-preferences -d 'Leave out what was saved from within xtop'
complete -c xtop -l ascii -d 'Use ASCII borders, meters, and graphs'
complete -c xtop -l no-mouse -d 'Keep the terminal\'s normal mouse behavior'
complete -c xtop -s h -l help -d 'Show this help'
complete -c xtop -l help-llm -d 'Print how to use xtop, written for a language model'
complete -c xtop -s V -l version -d 'Show version'
