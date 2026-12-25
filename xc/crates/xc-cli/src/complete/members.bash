# Paths in an archive (xc __complete). Everything else is _xc's.
_xc_or_members() {
    # Bash splits words at a colon, so the line itself is what xc gets.
    local line="${COMP_LINE:0:COMP_POINT}" answer name
    if ! answer="$(command xc __complete line "$line" 2>/dev/null)"; then
        _xc "$@"
        return
    fi
    COMPREPLY=()
    # In a quoted word, what bash puts back is taken as it is.
    local quoted= before="$2"
    [[ "$line" == *[\'\"]"$2" ]] && quoted=1
    if [[ -z "$quoted" && "$COMP_WORDBREAKS" == *:* ]]; then
        # Bash replaces only what comes after the last colon.
        local word="${line##*[[:space:]]}"
        [[ "$word" == *:* ]] && before="${word%"${word##*:}"}" || before=""
    else
        before=""
    fi
    while IFS= read -r name; do
        [[ -n "$name" ]] || continue
        name="${name#"$before"}"
        [[ -n "$quoted" ]] || name="$(printf '%q' "$name")"
        COMPREPLY+=("$name")
    done <<<"$answer"
    if [[ ${#COMPREPLY[@]} -eq 1 && "${COMPREPLY[0]}" == */ ]] && type compopt >/dev/null 2>&1; then
        compopt -o nospace
    fi
    return 0
}
