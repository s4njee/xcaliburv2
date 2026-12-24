# Names and ids of jobs, services and timers, from the daemon (xq __complete).
_xq_or_names() {
    local cur="${COMP_WORDS[COMP_CWORD]}" prev="${COMP_WORDS[COMP_CWORD-1]}" word sub="" kind="" i
    for ((i = 1; i < COMP_CWORD; i++)); do
        word="${COMP_WORDS[i]}"
        [[ "$word" == -* ]] && continue
        if [[ "$sub" == timers ]]; then
            kind=timers
            break
        fi
        sub="$word"
        case "$sub" in
            @JOBS@) kind=jobs; break ;;
            @SERVICES@) kind=services; break ;;
            timers) ;;
            *) break ;;
        esac
    done
    case "$prev" in
        --after|--after-any|--before) kind=jobs ;;
    esac
    if [[ -z "$kind" || "$cur" == -* ]]; then
        _xq "$@"
        return
    fi
    COMPREPLY=($(compgen -W "$(command xq __complete "$kind" 2>/dev/null | cut -f1)" -- "$cur"))
}
