complete -c xtop -l interval -d 'Sampling interval: 0.5, 1, 2, or 5 (default: 1)' -r
complete -c xtop -l interface -d 'Network interface (default: automatic selection)' -r
complete -c xtop -l btop-theme -d 'Import a btop .theme file' -r
complete -c xtop -l theme -d 'Initial theme (default: xtop, or YAML preference)' -r
complete -c xtop -l config -d 'Settings/theme YAML (default: ~/.config/xcalibur/xtop.yaml, or ~/.config/xtop/config.yaml while only that exists)' -r
complete -c xtop -l layout -d 'auto, compact, or processes (default: auto)' -r
complete -c xtop -l color -d 'auto, rgb, indexed, or never (default: auto)' -r
complete -c xtop -l fixture -d 'Display deterministic sample data instead of live metrics'
complete -c xtop -l list-themes -d 'List bundled and configured themes'
complete -c xtop -l ascii -d 'Use ASCII borders, meters, and graphs'
complete -c xtop -l no-mouse -d 'Keep the terminal\'s normal mouse behavior'
complete -c xtop -s h -l help -d 'Show this help'
complete -c xtop -s V -l version -d 'Show version'
