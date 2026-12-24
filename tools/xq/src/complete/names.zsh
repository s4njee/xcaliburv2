# Names and ids of jobs, services and timers, from the daemon (xq __complete).
(( $+functions[_xq_names] )) ||
_xq_names() {
    local -a lines shown
    local line
    for line in ${(f)"$(command xq __complete $1 2>/dev/null)"}; do
        shown+=("${${line%%$'\t'*}//:/\\:}:${line#*$'\t'}")
    done
    _describe -V $1 shown
}
