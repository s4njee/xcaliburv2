# HOST:PATH: what is there, asked over ssh (xs --complete-path). Everything else is a file here.
(( $+functions[_xs_paths] )) ||
_xs_paths() {
    local word=${(Q)PREFIX}
    if [[ $word != [A-Za-z0-9_]*:* || $word == *://* || ${word%%:*} == */* ]]; then
        _files
        return
    fi
    local -a all folders files
    all=(${(f)"$(command xs --complete-path $word 2>/dev/null)"})
    folders=(${(M)all:#*/})
    files=(${all:#*/})
    local ret=1
    # Only the last part of each is shown.
    local -a shown
    shown=(${${folders%/}##*[:/]})
    shown=(${^shown}/)
    (( $#folders )) && compadd -S '' -d shown -- $folders && ret=0
    shown=(${files##*[:/]})
    (( $#files )) && compadd -d shown -- $files && ret=0
    return ret
}
