# Paths in an archive (xc __complete).
(( $+functions[_xc_members] )) ||
_xc_members() {
    local answer
    answer="$(command xc __complete words "${(@Q)words[1,CURRENT-1]}" "${(Q)PREFIX}" 2>/dev/null)" || {
        _files
        return
    }
    local -a all folders files shown
    all=(${(f)answer})
    folders=(${(M)all:#*/})
    files=(${all:#*/})
    local ret=1
    # Only the last part of each is shown.
    shown=(${${folders%/}##*/})
    shown=(${^shown}/)
    (( $#folders )) && compadd -S '' -d shown -- $folders && ret=0
    shown=(${files##*/})
    (( $#files )) && compadd -d shown -- $files && ret=0
    return ret
}
