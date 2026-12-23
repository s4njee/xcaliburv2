# HOST:PATH: what is there, asked over ssh (xs --complete-path). Everything else is _xs's.
_xs_or_remote() {
    # Bash splits words at a colon, so the word is taken from the line itself.
    local line="${COMP_LINE:0:COMP_POINT}" word head name
    word="${line##*[[:space:]]}"
    head="${line%"$word"}"
    while [[ "$head" == *\\[[:space:]] ]]; do
        name="${head%\\[[:space:]]}"
        name="${name##*[[:space:]]}"
        word="${head:$((${#head} - ${#name} - 2))}$word"
        head="${line%"$word"}"
    done
    if [[ "$word" != [A-Za-z0-9_]*:* || "$word" == *://* || "${word%%:*}" == */* || "$word" == *[\'\"\$\`]* ]]; then
        _xs "$@"
        return
    fi
    word="${word//\\/}"
    # What bash puts back is only what comes after the last colon.
    local before=""
    [[ "$COMP_WORDBREAKS" == *:* ]] && before="${word%"${word##*:}"}"
    COMPREPLY=()
    while IFS= read -r name; do
        COMPREPLY+=("$(printf '%q' "${name#"$before"}")")
    done < <(command xs --complete-path "$word" 2>/dev/null)
    if [[ ${#COMPREPLY[@]} -eq 1 && "${COMPREPLY[0]}" == */ ]] && type compopt >/dev/null 2>&1; then
        compopt -o nospace
    fi
    return 0
}
