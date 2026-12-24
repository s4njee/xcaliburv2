# Paths in an archive (xc __complete).
function __fish_xc_in_archive
    set -l words (commandline -opc)
    set -l word (commandline -ct | string unescape)
    set -g __fish_xc_members (command xc __complete words $words[2..-1] "$word" 2>/dev/null)
end
complete -c xc -n __fish_xc_in_archive -f -a '$__fish_xc_members'
