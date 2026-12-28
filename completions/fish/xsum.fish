# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xsum_global_optspecs
    string join \n r/recursive= c/check= root= listed-only signature= public-key= algo= q/quiet v/verbose progress= color= help-llm h/help V/version
end

function __fish_xsum_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xsum_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xsum_using_subcommand
    set -l cmd (__fish_xsum_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xsum -n "__fish_xsum_needs_command" -s r -l recursive -d 'Hash every regular file under DIRECTORY' -r -F
complete -c xsum -n "__fish_xsum_needs_command" -s c -l check -d 'Check a manifest (use - for stdin)' -r -F
complete -c xsum -n "__fish_xsum_needs_command" -l root -d 'Directory against which manifest paths are resolved' -r -F
complete -c xsum -n "__fish_xsum_needs_command" -l signature -d 'Require a valid detached signature before checking files' -r -F
complete -c xsum -n "__fish_xsum_needs_command" -l public-key -d 'Trusted public key for the manifest signature' -r -F
complete -c xsum -n "__fish_xsum_needs_command" -l algo -d 'File digest algorithm (default BLAKE3 or the manifest\'s algorithm)' -r -f -a "blake3\t''
xxh3\t''
sha256\t''
sha512\t''
sha3-512\t''
shake256-512\t''"
complete -c xsum -n "__fish_xsum_needs_command" -l progress -d 'Job status on stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xsum -n "__fish_xsum_needs_command" -l color -d 'When to use color in the live display' -r
complete -c xsum -n "__fish_xsum_needs_command" -l listed-only -d 'Verify listed files without scanning for extras'
complete -c xsum -n "__fish_xsum_needs_command" -s q -l quiet -d 'Suppress successful check output'
complete -c xsum -n "__fish_xsum_needs_command" -s v -l verbose -d 'Report verification and comparison counts'
complete -c xsum -n "__fish_xsum_needs_command" -l help-llm -d 'Print this tool\'s page for language models'
complete -c xsum -n "__fish_xsum_needs_command" -s h -l help -d 'Print help'
complete -c xsum -n "__fish_xsum_needs_command" -s V -l version -d 'Print version'
complete -c xsum -n "__fish_xsum_needs_command" -a "diff" -d 'Compare local or host:directory trees'
complete -c xsum -n "__fish_xsum_needs_command" -a "keygen" -d 'Generate a post-quantum signing key and its .pub file'
complete -c xsum -n "__fish_xsum_needs_command" -a "sign" -d 'Sign a checksum manifest with a private key'
complete -c xsum -n "__fish_xsum_needs_command" -a "verify-signature" -d 'Authenticate a manifest with a trusted public key'
complete -c xsum -n "__fish_xsum_needs_command" -a "help" -d 'Print this message or the help of the given subcommand(s)'
complete -c xsum -n "__fish_xsum_using_subcommand diff" -l algo -d 'File digest algorithm (default BLAKE3 or the manifest\'s algorithm)' -r -f -a "blake3\t''
xxh3\t''
sha256\t''
sha512\t''
sha3-512\t''
shake256-512\t''"
complete -c xsum -n "__fish_xsum_using_subcommand diff" -l progress -d 'Job status on stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xsum -n "__fish_xsum_using_subcommand diff" -l color -d 'When to use color in the live display' -r
complete -c xsum -n "__fish_xsum_using_subcommand diff" -l quick -d 'Trust matching file size and modification time'
complete -c xsum -n "__fish_xsum_using_subcommand diff" -l json -d 'Print the differences as one JSON document'
complete -c xsum -n "__fish_xsum_using_subcommand diff" -s q -l quiet -d 'Suppress successful check output'
complete -c xsum -n "__fish_xsum_using_subcommand diff" -s v -l verbose -d 'Report verification and comparison counts'
complete -c xsum -n "__fish_xsum_using_subcommand diff" -s h -l help -d 'Print help'
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -s o -l out -d 'Private key path' -r -F
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -l sig-algo -d 'Signature algorithm' -r -f -a "ml-dsa-44\t''
ml-dsa-65\t''
ml-dsa-87\t''
slh-dsa-sha2-192f\t''"
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -l algo -d 'File digest algorithm (default BLAKE3 or the manifest\'s algorithm)' -r -f -a "blake3\t''
xxh3\t''
sha256\t''
sha512\t''
sha3-512\t''
shake256-512\t''"
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -l progress -d 'Job status on stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -l color -d 'When to use color in the live display' -r
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -s q -l quiet -d 'Suppress successful check output'
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -s v -l verbose -d 'Report verification and comparison counts'
complete -c xsum -n "__fish_xsum_using_subcommand keygen" -s h -l help -d 'Print help'
complete -c xsum -n "__fish_xsum_using_subcommand sign" -l key -d 'Private key' -r -F
complete -c xsum -n "__fish_xsum_using_subcommand sign" -s o -l out -d 'Detached signature path' -r -F
complete -c xsum -n "__fish_xsum_using_subcommand sign" -l algo -d 'File digest algorithm (default BLAKE3 or the manifest\'s algorithm)' -r -f -a "blake3\t''
xxh3\t''
sha256\t''
sha512\t''
sha3-512\t''
shake256-512\t''"
complete -c xsum -n "__fish_xsum_using_subcommand sign" -l progress -d 'Job status on stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xsum -n "__fish_xsum_using_subcommand sign" -l color -d 'When to use color in the live display' -r
complete -c xsum -n "__fish_xsum_using_subcommand sign" -s q -l quiet -d 'Suppress successful check output'
complete -c xsum -n "__fish_xsum_using_subcommand sign" -s v -l verbose -d 'Report verification and comparison counts'
complete -c xsum -n "__fish_xsum_using_subcommand sign" -s h -l help -d 'Print help'
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -l key -d 'Trusted public key' -r -F
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -l signature -d 'Detached signature path' -r -F
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -l algo -d 'File digest algorithm (default BLAKE3 or the manifest\'s algorithm)' -r -f -a "blake3\t''
xxh3\t''
sha256\t''
sha512\t''
sha3-512\t''
shake256-512\t''"
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -l progress -d 'Job status on stderr' -r -f -a "auto\t''
always\t''
never\t''
json\t''"
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -l color -d 'When to use color in the live display' -r
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -s q -l quiet -d 'Suppress successful check output'
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -s v -l verbose -d 'Report verification and comparison counts'
complete -c xsum -n "__fish_xsum_using_subcommand verify-signature" -s h -l help -d 'Print help'
complete -c xsum -n "__fish_xsum_using_subcommand help; and not __fish_seen_subcommand_from diff keygen sign verify-signature help" -f -a "diff" -d 'Compare local or host:directory trees'
complete -c xsum -n "__fish_xsum_using_subcommand help; and not __fish_seen_subcommand_from diff keygen sign verify-signature help" -f -a "keygen" -d 'Generate a post-quantum signing key and its .pub file'
complete -c xsum -n "__fish_xsum_using_subcommand help; and not __fish_seen_subcommand_from diff keygen sign verify-signature help" -f -a "sign" -d 'Sign a checksum manifest with a private key'
complete -c xsum -n "__fish_xsum_using_subcommand help; and not __fish_seen_subcommand_from diff keygen sign verify-signature help" -f -a "verify-signature" -d 'Authenticate a manifest with a trusted public key'
complete -c xsum -n "__fish_xsum_using_subcommand help; and not __fish_seen_subcommand_from diff keygen sign verify-signature help" -f -a "help" -d 'Print this message or the help of the given subcommand(s)'
