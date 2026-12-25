# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xc_global_optspecs
    string join \n q/quiet v/verbose strict warnings-file= color= no-config error-format= progress= help-llm h/help V/version
end

function __fish_xc_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xc_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xc_using_subcommand
    set -l cmd (__fish_xc_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xc -n "__fish_xc_needs_command" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_needs_command" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_needs_command" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_needs_command" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_needs_command" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_needs_command" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_needs_command" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_needs_command" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_needs_command" -l help-llm -d 'Print how to use xc, written for a language model'
complete -c xc -n "__fish_xc_needs_command" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_needs_command" -s V -l version -d 'Print version'
complete -c xc -n "__fish_xc_needs_command" -f -a "create" -d 'Create an archive from one or more files or directories'
complete -c xc -n "__fish_xc_needs_command" -f -a "c" -d 'Create an archive from one or more files or directories'
complete -c xc -n "__fish_xc_needs_command" -f -a "verify" -d 'Check an archive or restored directory against a manifest'
complete -c xc -n "__fish_xc_needs_command" -f -a "sign" -d 'Sign an archive manifest with Ed25519 and ML-DSA-65'
complete -c xc -n "__fish_xc_needs_command" -f -a "key" -d 'Manage named keys for encryption and signing, and other people\'s public keys'
complete -c xc -n "__fish_xc_needs_command" -f -a "rekey" -d 'Change who can open an archive that is encrypted with age'
complete -c xc -n "__fish_xc_needs_command" -f -a "manifest" -d 'Generate an archive and member manifest on stdout'
complete -c xc -n "__fish_xc_needs_command" -f -a "convert" -d 'Convert an archive to another writable format'
complete -c xc -n "__fish_xc_needs_command" -f -a "recompress" -d 'Compress an archive again, keeping the original'
complete -c xc -n "__fish_xc_needs_command" -f -a "append" -d 'Append members to an xc seekable tar.zst archive'
complete -c xc -n "__fish_xc_needs_command" -f -a "add" -d 'Add or replace members in an existing archive'
complete -c xc -n "__fish_xc_needs_command" -f -a "rm" -d 'Remove selected members from an existing archive'
complete -c xc -n "__fish_xc_needs_command" -f -a "mv" -d 'Rename an archive member or directory'
complete -c xc -n "__fish_xc_needs_command" -f -a "grep" -d 'Search the contents of archived files'
complete -c xc -n "__fish_xc_needs_command" -f -a "sum" -d 'Write checksums of the files in an archive, as sha256sum and its like do'
complete -c xc -n "__fish_xc_needs_command" -f -a "diff" -d 'Show what changed between two archives, or between an archive and a folder'
complete -c xc -n "__fish_xc_needs_command" -f -a "find" -d 'Find which archives hold a file, by its contents or its name'
complete -c xc -n "__fish_xc_needs_command" -f -a "catalog" -d 'Show the archives in a folder: their size, age, contents and who signed them'
complete -c xc -n "__fish_xc_needs_command" -f -a "desktop" -d 'Extract and compress from the menus of Finder, Dolphin and GNOME Files'
complete -c xc -n "__fish_xc_needs_command" -f -a "list" -d 'List entries in an archive, detecting the format from its contents'
complete -c xc -n "__fish_xc_needs_command" -f -a "l" -d 'List entries in an archive, detecting the format from its contents'
complete -c xc -n "__fish_xc_needs_command" -f -a "ls" -d 'List entries in an archive, detecting the format from its contents'
complete -c xc -n "__fish_xc_needs_command" -f -a "info" -d 'Show an archive\'s format, entry counts, sizes, and metadata'
complete -c xc -n "__fish_xc_needs_command" -f -a "i" -d 'Show an archive\'s format, entry counts, sizes, and metadata'
complete -c xc -n "__fish_xc_needs_command" -f -a "cat" -d 'Write one or more archive members to stdout'
complete -c xc -n "__fish_xc_needs_command" -f -a "view" -d 'Read an archive member as text in a terminal pager'
complete -c xc -n "__fish_xc_needs_command" -f -a "browse" -d 'Browse, preview and mark archive members in a terminal'
complete -c xc -n "__fish_xc_needs_command" -f -a "extract" -d 'Extract an archive or unpack one compressed file'
complete -c xc -n "__fish_xc_needs_command" -f -a "x" -d 'Extract an archive or unpack one compressed file'
complete -c xc -n "__fish_xc_needs_command" -f -a "compress" -d 'Compress files without wrapping them in a tar archive'
complete -c xc -n "__fish_xc_needs_command" -f -a "decompress" -d 'Decompress files, detecting each codec from the input bytes'
complete -c xc -n "__fish_xc_needs_command" -f -a "test" -d 'Read every archive member and check its integrity without extracting it'
complete -c xc -n "__fish_xc_needs_command" -f -a "t" -d 'Read every archive member and check its integrity without extracting it'
complete -c xc -n "__fish_xc_needs_command" -f -a "worker" -d 'Run one job for a GUI using the JSON worker protocol'
complete -c xc -n "__fish_xc_needs_command" -f -a "config" -d 'Show the settings in effect and where each one comes from'
complete -c xc -n "__fish_xc_needs_command" -f -a "doctor" -d 'Show what this xc can do on this computer, and what is missing'
complete -c xc -n "__fish_xc_needs_command" -f -a "help" -d 'Show help for a command or a topic such as formats, levels, or presets'
complete -c xc -n "__fish_xc_using_subcommand create" -s f -l format -d 'Choose a format instead of inferring it from the archive suffix' -r -f -a "tar\t''
tar.gz\t''
tar.bz2\t''
tar.bz3\t'Experimental bzip3-compressed tar (requires the experimental-bzip3 feature)'
tar.xz\t''
tar.zst\t''
tar.lz4\t''
zip\t''
7z\t''
rar\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -l level -d 'Override the format\'s default compression level. See xc help levels' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l frame-size -d 'Cut a .tar.zst into parts of SIZE that are compressed by themselves (default: 16M to 64M, by level)' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l budget -d 'Choose the level that compresses best within TIME, such as 30s or 5m' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l sign -d 'Sign the manifest with a managed key name or key file prefix. Implies --manifest' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l sign-also -d 'Also sign with the selected algorithm' -r -f -a "slh-dsa\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -l hash -d 'Select manifest hashes. Repeat this option or separate values with commas' -r -f -a "blake3\t''
sha256\t''
sha3-256\t''
sha512\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -l for -d 'Use desktop-compatible ZIP names and metadata' -r -f -a "windows\t''
mac\t''
portable\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -s C -l directory -d 'Resolve the inputs from this directory. The archive\'s own path is not affected' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l as -d 'Add SRC under the name DST. Repeat for more inputs. The last = separates the two' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l files-from -d 'Also add the names in this file, one on each line. Use - to read them from standard input' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l prefix -d 'Prepend this relative path to member names' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l split-size -d 'Write independent tar shards of at most this size (for example 1G)' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l volume-size -d 'Cut the archive into files of this size, named .001, .002 and on, which 7-Zip opens too. All of them are needed to read it. The last can be smaller' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l encrypt -d 'Encrypt a ZIP or 7z with AES, or a ZIP with the legacy ZipCrypto method, or put the whole archive in an age file (age, a preview), as a name ending in .age does' -r -f -a "aes\t''
zipcrypto\t''
age\t'The whole archive inside an age file, as a name ending in .age chooses'"
complete -c xc -n "__fish_xc_using_subcommand create" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand create" -s r -l recipient -d 'Encrypt to RECIPIENT: a name from xc key list, or a public key, age1pq1… (post-quantum), age1… (X25519) or age1NAME1… (hardware, with age-plugin-NAME). Repeat for more; each can open the archive alone. The default is the nearest .xc-recipients file, then the setting encrypt.recipients, then a passphrase' -r
complete -c xc -n "__fish_xc_using_subcommand create" -s R -l recipients-file -d 'Encrypt to every recipient in FILE, one a line, as age -R reads it' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l work-factor -d 'For a passphrase, scrypt\'s work factor: log2 of N, 10 to 22. By default age picks one that takes about a second on this machine' -r
complete -c xc -n "__fish_xc_using_subcommand create" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand create" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand create" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand create" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand create" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand create" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand create" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand create" -l overwrite -d 'Replace an existing archive after creation succeeds'
complete -c xc -n "__fish_xc_using_subcommand create" -l long -d 'Make a .tar.zst smaller by finding repetitions up to 128 MiB apart. It is one stream then, as with --no-seekable'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-seekable -d 'Write a .tar.zst as one stream, which reads a single file only by decoding all before it'
complete -c xc -n "__fish_xc_using_subcommand create" -l dry-run -d 'Show what would go into the archive, without writing anything'
complete -c xc -n "__fish_xc_using_subcommand create" -l verify -d 'Read back and verify every member before publishing the new archive'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-verify -d 'Don\'t verify, even when create.verify is set'
complete -c xc -n "__fish_xc_using_subcommand create" -l checksum -d 'Write a SHA-256 checksum to ARCHIVE.sha256'
complete -c xc -n "__fish_xc_using_subcommand create" -l manifest -d 'Write archive and member digests to ARCHIVE.manifest. Defaults to BLAKE3'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-manifest -d 'Skip manifest creation, even when create.manifest is set'
complete -c xc -n "__fish_xc_using_subcommand create" -l outboard -d 'Record BLAKE3 range proofs for members larger than 64 MiB'
complete -c xc -n "__fish_xc_using_subcommand create" -l plain-hashes -d 'For an archive inside age, record the hashes of its files as other tools compute them. By default they take the key of the archive, so that the manifest inside doesn\'t tell someone without the files which known files they are'
complete -c xc -n "__fish_xc_using_subcommand create" -l keep-mac-metadata -d 'Include .DS_Store when creating a ZIP'
complete -c xc -n "__fish_xc_using_subcommand create" -l print-size-hint -d 'Print the exact encoded byte count for the receiver of a pipe'
complete -c xc -n "__fish_xc_using_subcommand create" -l reproducible -d 'Normalize release metadata using SOURCE_DATE_EPOCH. With --sign, also write SHA256SUMS'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-xattrs -d 'Leave extended attributes and ACLs out of a tar'
complete -c xc -n "__fish_xc_using_subcommand create" -s 0 -l null -d 'The names in --files-from end with a NUL byte instead of a line break'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-recursion -d 'Add folders without what is in them'
complete -c xc -n "__fish_xc_using_subcommand create" -l absolute-names -d 'Store absolute inputs under their whole path, without the leading /'
complete -c xc -n "__fish_xc_using_subcommand create" -l exclude-vcs -d 'Leave out the files and folders of version control systems, such as .git'
complete -c xc -n "__fish_xc_using_subcommand create" -l gitignore -d 'Leave out what the .gitignore files in and above the inputs say'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-xcignore -d 'Do not read .xcignore files'
complete -c xc -n "__fish_xc_using_subcommand create" -l git -d 'Archive tracked working-tree files, ignoring untracked files'
complete -c xc -n "__fish_xc_using_subcommand create" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand create" -l classic-ok -d 'Accept that a future quantum computer could open what goes to X25519 recipients, without a warning, or to hardware keys, which are refused otherwise'
complete -c xc -n "__fish_xc_using_subcommand create" -l armor -d 'Write the age file as text, for mail and paste. For archives up to 16 MiB'
complete -c xc -n "__fish_xc_using_subcommand create" -l pad -d 'Pad the archive to one of a few sizes, so that the size of the file says little about what is inside. It gets 9% larger on average and 19% at most. This is the default for tar, tar.zst, tar.gz and tar.xz, unless the setting encrypt.pad is false'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-pad -d 'Do not pad the archive'
complete -c xc -n "__fish_xc_using_subcommand create" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand create" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand create" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand create" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand create" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand create" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand create" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand c" -s f -l format -d 'Choose a format instead of inferring it from the archive suffix' -r -f -a "tar\t''
tar.gz\t''
tar.bz2\t''
tar.bz3\t'Experimental bzip3-compressed tar (requires the experimental-bzip3 feature)'
tar.xz\t''
tar.zst\t''
tar.lz4\t''
zip\t''
7z\t''
rar\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -l level -d 'Override the format\'s default compression level. See xc help levels' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l frame-size -d 'Cut a .tar.zst into parts of SIZE that are compressed by themselves (default: 16M to 64M, by level)' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l budget -d 'Choose the level that compresses best within TIME, such as 30s or 5m' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l sign -d 'Sign the manifest with a managed key name or key file prefix. Implies --manifest' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l sign-also -d 'Also sign with the selected algorithm' -r -f -a "slh-dsa\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -l hash -d 'Select manifest hashes. Repeat this option or separate values with commas' -r -f -a "blake3\t''
sha256\t''
sha3-256\t''
sha512\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -l for -d 'Use desktop-compatible ZIP names and metadata' -r -f -a "windows\t''
mac\t''
portable\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -s C -l directory -d 'Resolve the inputs from this directory. The archive\'s own path is not affected' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l as -d 'Add SRC under the name DST. Repeat for more inputs. The last = separates the two' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l files-from -d 'Also add the names in this file, one on each line. Use - to read them from standard input' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l prefix -d 'Prepend this relative path to member names' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l split-size -d 'Write independent tar shards of at most this size (for example 1G)' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l volume-size -d 'Cut the archive into files of this size, named .001, .002 and on, which 7-Zip opens too. All of them are needed to read it. The last can be smaller' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l encrypt -d 'Encrypt a ZIP or 7z with AES, or a ZIP with the legacy ZipCrypto method, or put the whole archive in an age file (age, a preview), as a name ending in .age does' -r -f -a "aes\t''
zipcrypto\t''
age\t'The whole archive inside an age file, as a name ending in .age chooses'"
complete -c xc -n "__fish_xc_using_subcommand c" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand c" -s r -l recipient -d 'Encrypt to RECIPIENT: a name from xc key list, or a public key, age1pq1… (post-quantum), age1… (X25519) or age1NAME1… (hardware, with age-plugin-NAME). Repeat for more; each can open the archive alone. The default is the nearest .xc-recipients file, then the setting encrypt.recipients, then a passphrase' -r
complete -c xc -n "__fish_xc_using_subcommand c" -s R -l recipients-file -d 'Encrypt to every recipient in FILE, one a line, as age -R reads it' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l work-factor -d 'For a passphrase, scrypt\'s work factor: log2 of N, 10 to 22. By default age picks one that takes about a second on this machine' -r
complete -c xc -n "__fish_xc_using_subcommand c" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand c" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand c" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand c" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand c" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand c" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand c" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand c" -l overwrite -d 'Replace an existing archive after creation succeeds'
complete -c xc -n "__fish_xc_using_subcommand c" -l long -d 'Make a .tar.zst smaller by finding repetitions up to 128 MiB apart. It is one stream then, as with --no-seekable'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-seekable -d 'Write a .tar.zst as one stream, which reads a single file only by decoding all before it'
complete -c xc -n "__fish_xc_using_subcommand c" -l dry-run -d 'Show what would go into the archive, without writing anything'
complete -c xc -n "__fish_xc_using_subcommand c" -l verify -d 'Read back and verify every member before publishing the new archive'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-verify -d 'Don\'t verify, even when create.verify is set'
complete -c xc -n "__fish_xc_using_subcommand c" -l checksum -d 'Write a SHA-256 checksum to ARCHIVE.sha256'
complete -c xc -n "__fish_xc_using_subcommand c" -l manifest -d 'Write archive and member digests to ARCHIVE.manifest. Defaults to BLAKE3'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-manifest -d 'Skip manifest creation, even when create.manifest is set'
complete -c xc -n "__fish_xc_using_subcommand c" -l outboard -d 'Record BLAKE3 range proofs for members larger than 64 MiB'
complete -c xc -n "__fish_xc_using_subcommand c" -l plain-hashes -d 'For an archive inside age, record the hashes of its files as other tools compute them. By default they take the key of the archive, so that the manifest inside doesn\'t tell someone without the files which known files they are'
complete -c xc -n "__fish_xc_using_subcommand c" -l keep-mac-metadata -d 'Include .DS_Store when creating a ZIP'
complete -c xc -n "__fish_xc_using_subcommand c" -l print-size-hint -d 'Print the exact encoded byte count for the receiver of a pipe'
complete -c xc -n "__fish_xc_using_subcommand c" -l reproducible -d 'Normalize release metadata using SOURCE_DATE_EPOCH. With --sign, also write SHA256SUMS'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-xattrs -d 'Leave extended attributes and ACLs out of a tar'
complete -c xc -n "__fish_xc_using_subcommand c" -s 0 -l null -d 'The names in --files-from end with a NUL byte instead of a line break'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-recursion -d 'Add folders without what is in them'
complete -c xc -n "__fish_xc_using_subcommand c" -l absolute-names -d 'Store absolute inputs under their whole path, without the leading /'
complete -c xc -n "__fish_xc_using_subcommand c" -l exclude-vcs -d 'Leave out the files and folders of version control systems, such as .git'
complete -c xc -n "__fish_xc_using_subcommand c" -l gitignore -d 'Leave out what the .gitignore files in and above the inputs say'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-xcignore -d 'Do not read .xcignore files'
complete -c xc -n "__fish_xc_using_subcommand c" -l git -d 'Archive tracked working-tree files, ignoring untracked files'
complete -c xc -n "__fish_xc_using_subcommand c" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand c" -l classic-ok -d 'Accept that a future quantum computer could open what goes to X25519 recipients, without a warning, or to hardware keys, which are refused otherwise'
complete -c xc -n "__fish_xc_using_subcommand c" -l armor -d 'Write the age file as text, for mail and paste. For archives up to 16 MiB'
complete -c xc -n "__fish_xc_using_subcommand c" -l pad -d 'Pad the archive to one of a few sizes, so that the size of the file says little about what is inside. It gets 9% larger on average and 19% at most. This is the default for tar, tar.zst, tar.gz and tar.xz, unless the setting encrypt.pad is false'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-pad -d 'Do not pad the archive'
complete -c xc -n "__fish_xc_using_subcommand c" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand c" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand c" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand c" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand c" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand c" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand c" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand verify" -l tree -d 'Compare a restored directory with the supplied manifest' -r -F
complete -c xc -n "__fish_xc_using_subcommand verify" -l key -d 'Require the manifest signatures using a trusted key name, public key file, or key prefix' -r -F
complete -c xc -n "__fish_xc_using_subcommand verify" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand verify" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand verify" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand verify" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand verify" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand verify" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand verify" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand verify" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand verify" -l members -d 'Also read and compare every archived member against the manifest'
complete -c xc -n "__fish_xc_using_subcommand verify" -l content-only -d 'Compare paths and contents while ignoring ownership, modes, times, and hardlink identity'
complete -c xc -n "__fish_xc_using_subcommand verify" -l json -d 'Write one versioned verification report on stdout'
complete -c xc -n "__fish_xc_using_subcommand verify" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand verify" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand verify" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand verify" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand verify" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand sign" -l key -d 'Managed signing key name or prefix of the signing key files' -r -F
complete -c xc -n "__fish_xc_using_subcommand sign" -l sign-also -d 'Also sign with the selected algorithm' -r -f -a "slh-dsa\t''"
complete -c xc -n "__fish_xc_using_subcommand sign" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand sign" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand sign" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand sign" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand sign" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand sign" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand sign" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand sign" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand sign" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand sign" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand sign" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "new" -d 'Generate a named key pair: a post-quantum encryption key, or a signing key'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "list" -d 'List named keys, saved recipients and their fingerprints'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "show" -d 'Print a named key\'s public half, for others to encrypt to or to check signatures with'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "add-recipient" -d 'Save other people\'s public keys under a name, for -r NAME'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "passphrase" -d 'Print a new passphrase of eight random words'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "trust" -d 'Trust a published signing key under a local name'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "protect" -d 'Encrypt a private key or save its passphrase in the system wallet'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "export" -d 'Print a private key for offline recovery'
complete -c xc -n "__fish_xc_using_subcommand key; and not __fish_seen_subcommand_from new list show add-recipient passphrase trust protect export import" -f -a "import" -d 'Recover a private key from a printable backup'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l sign-also -d 'Also generate an SLH-DSA key for optional hash-based signatures' -r -f -a "slh-dsa\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l plugin -d 'Encrypt the private key to a hardware key: FILE is the identity file that its age plugin makes, such as age-plugin-yubikey' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l sign -d 'Generate independent Ed25519 and ML-DSA-65 signing keys instead of an encryption key'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l classic -d 'Make an X25519 encryption key, for people whose age is older than 1.3. A future quantum computer could open what is encrypted to it'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l protect -d 'Encrypt the private key with an age passphrase'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l json -d 'Print the key\'s public information as JSON'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from new" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l sign -d 'List signing keys only'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l json -d 'Print public key information as JSON'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l sign -d 'Show the signing public key'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l json -d 'Print the key\'s public information as JSON'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from show" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l file -d 'Read public keys from a file, one a line, or - for stdin' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l fingerprint -d 'Save only if this is the fingerprint, as the keys\' owner reads it out' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l replace -d 'Overwrite the recipients saved under this name'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l json -d 'Print the saved recipients as JSON'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from add-recipient" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from passphrase" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l for -d 'Limit this trust entry to archive basenames matching this glob' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from trust" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l plugin -d 'Encrypt the key to a hardware key instead of a passphrase: FILE is the identity file that its age plugin makes, such as age-plugin-yubikey. Who loses the hardware loses the key, so print it first, with xc key export --paper' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l sign -d 'Protect a signing key instead of an encryption key'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l keyring -d 'Remember the passphrase in the system keyring'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from protect" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l sign -d 'Export a signing key instead of an encryption key'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l paper -d 'Write a printable backup with checksums and a QR code'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from export" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l input -d 'Read the backup from a file. The default is stdin' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l plugin -d 'Encrypt the recovered private key to a hardware key: FILE is the identity file that its age plugin makes' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l sign -d 'Import only a signing key. Without it, the backup says which kind it holds'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l paper -d 'Parse a printable backup and verify its line checksums'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l protect -d 'Encrypt the recovered private key with an age passphrase'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l json -d 'Print the recovered key\'s public information as JSON'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand key; and __fish_seen_subcommand_from import" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l remove -d 'Take away the key NAME, or the one in FILE. An age header does not say whose it is, so this needs the private key. Without it, give everyone who may stay with -r' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -s r -l recipient -d 'Encrypt to RECIPIENT: a name from xc key list, or a public key, age1pq1… (post-quantum), age1… (X25519) or age1NAME1… (hardware, with age-plugin-NAME). Repeat for more; each can open the archive alone. The default is the nearest .xc-recipients file, then the setting encrypt.recipients, then a passphrase' -r
complete -c xc -n "__fish_xc_using_subcommand rekey" -s R -l recipients-file -d 'Encrypt to every recipient in FILE, one a line, as age -R reads it' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -l work-factor -d 'For a passphrase, scrypt\'s work factor: log2 of N, 10 to 22. By default age picks one that takes about a second on this machine' -r
complete -c xc -n "__fish_xc_using_subcommand rekey" -l new-password-file -d 'Encrypt to the new passphrase in FILE. --password-file has the one that opens the archive' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand rekey" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand rekey" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand rekey" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand rekey" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand rekey" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand rekey" -l add -d 'Let the recipients given with -r and -R open the archive too, and keep the others'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l fresh-key -d 'Encrypt the contents again under a new key. This is the default when an archive changes from X25519 to post-quantum recipients'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l header-only -d 'Change only the header, which is fast. Someone who knew the contents\' key still does'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l recursive -d 'Change every archive under a directory whose name ends as .tar.zst.age or .zip.age does'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l keep-going -d 'Go on with the next archive after a failure'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l classic-ok -d 'Accept that a future quantum computer could open what goes to X25519 recipients, without a warning, or to hardware keys, which are refused otherwise'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand rekey" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand rekey" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand rekey" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand rekey" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l export -d 'Export a verification file for a restored directory' -r -f -a "b3sum\t''
sha256sum\t''
mtree\t''"
complete -c xc -n "__fish_xc_using_subcommand manifest" -l hash -d 'Select manifest hashes. Repeat this option or separate values with commas' -r -f -a "blake3\t''
sha256\t''
sha3-256\t''
sha512\t''"
complete -c xc -n "__fish_xc_using_subcommand manifest" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand manifest" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand manifest" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand manifest" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand manifest" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand manifest" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand manifest" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand manifest" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand manifest" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand manifest" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand manifest" -l dupes -d 'List members with the same contents and the space they waste. Reads the archive\'s manifest when it has one (a .manifest file, a sidecar or the embedded copy)'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l inside -d 'For an archive inside age, list what is in it, which takes its key. By default the manifest describes only the encrypted file'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l outboard -d 'Record BLAKE3 range proofs for members larger than 64 MiB'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l plain-hashes -d 'For an archive inside age, record the hashes of its files as other tools compute them. By default they take the key of the archive, so that the manifest inside doesn\'t tell someone without the files which known files they are'
complete -c xc -n "__fish_xc_using_subcommand manifest" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand manifest" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand manifest" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand manifest" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand convert" -s f -l format -d 'Choose a format instead of inferring it from the output suffix' -r -f -a "tar\t''
tar.gz\t''
tar.bz2\t''
tar.bz3\t'Experimental bzip3-compressed tar (requires the experimental-bzip3 feature)'
tar.xz\t''
tar.zst\t''
tar.lz4\t''
zip\t''
7z\t''
rar\t''"
complete -c xc -n "__fish_xc_using_subcommand convert" -l level -d 'Override the output codec\'s default level' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand convert" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand convert" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -s r -l recipient -d 'Encrypt to RECIPIENT: a name from xc key list, or a public key, age1pq1… (post-quantum), age1… (X25519) or age1NAME1… (hardware, with age-plugin-NAME). Repeat for more; each can open the archive alone. The default is the nearest .xc-recipients file, then the setting encrypt.recipients, then a passphrase' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -s R -l recipients-file -d 'Encrypt to every recipient in FILE, one a line, as age -R reads it' -r -F
complete -c xc -n "__fish_xc_using_subcommand convert" -l work-factor -d 'For a passphrase, scrypt\'s work factor: log2 of N, 10 to 22. By default age picks one that takes about a second on this machine' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -l new-password-file -d 'Encrypt to the new passphrase in FILE. --password-file has the one that opens the archive' -r -F
complete -c xc -n "__fish_xc_using_subcommand convert" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand convert" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand convert" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand convert" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand convert" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand convert" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand convert" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand convert" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand convert" -l overwrite -d 'Replace an existing output after verification'
complete -c xc -n "__fish_xc_using_subcommand convert" -l classic-ok -d 'Accept that a future quantum computer could open what goes to X25519 recipients, without a warning, or to hardware keys, which are refused otherwise'
complete -c xc -n "__fish_xc_using_subcommand convert" -l armor -d 'Write the age file as text, for mail and paste. For archives up to 16 MiB'
complete -c xc -n "__fish_xc_using_subcommand convert" -l pad -d 'Pad the archive to one of a few sizes, so that the size of the file says little about what is inside. It gets 9% larger on average and 19% at most. This is the default for tar, tar.zst, tar.gz and tar.xz, unless the setting encrypt.pad is false'
complete -c xc -n "__fish_xc_using_subcommand convert" -l no-pad -d 'Do not pad the archive'
complete -c xc -n "__fish_xc_using_subcommand convert" -l weak-ok -d 'Accept a new passphrase or password that is easy to guess'
complete -c xc -n "__fish_xc_using_subcommand convert" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand convert" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand convert" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand convert" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand convert" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand convert" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand convert" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand recompress" -s o -l output -d 'Name the new archive explicitly' -r -F
complete -c xc -n "__fish_xc_using_subcommand recompress" -s f -l format -d 'Choose another archive format or keep the original format' -r -f -a "tar\t''
tar.gz\t''
tar.bz2\t''
tar.bz3\t'Experimental bzip3-compressed tar (requires the experimental-bzip3 feature)'
tar.xz\t''
tar.zst\t''
tar.lz4\t''
zip\t''
7z\t''
rar\t''"
complete -c xc -n "__fish_xc_using_subcommand recompress" -l level -d 'Override the output codec\'s default level' -r
complete -c xc -n "__fish_xc_using_subcommand recompress" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand recompress" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand recompress" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand recompress" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand recompress" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand recompress" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand recompress" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l overwrite -d 'Replace an existing output after verification'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand recompress" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand recompress" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand recompress" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand recompress" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand append" -l level -d 'Zstandard level for the new frames' -r
complete -c xc -n "__fish_xc_using_subcommand append" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand append" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand append" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand append" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand append" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand append" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand append" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand append" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand append" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand append" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand append" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand append" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand append" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand append" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand append" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand append" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand append" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand append" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand append" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand append" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand add" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand add" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand add" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand add" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand add" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand add" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand add" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand add" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand add" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand add" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand add" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand add" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand add" -l dry-run -d 'Show what would change without writing an archive'
complete -c xc -n "__fish_xc_using_subcommand add" -s i -l ignore-case -d 'Ignore case when matching member names'
complete -c xc -n "__fish_xc_using_subcommand add" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand add" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand add" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand add" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand add" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand add" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand add" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand rm" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand rm" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand rm" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand rm" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand rm" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand rm" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand rm" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand rm" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand rm" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand rm" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand rm" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand rm" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand rm" -l dry-run -d 'Show what would change without writing an archive'
complete -c xc -n "__fish_xc_using_subcommand rm" -s i -l ignore-case -d 'Ignore case when matching member names'
complete -c xc -n "__fish_xc_using_subcommand rm" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand rm" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand rm" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand rm" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand rm" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand rm" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand rm" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand mv" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand mv" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand mv" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand mv" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand mv" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand mv" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand mv" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand mv" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand mv" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand mv" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand mv" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand mv" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand mv" -l dry-run -d 'Show what would change without writing an archive'
complete -c xc -n "__fish_xc_using_subcommand mv" -s i -l ignore-case -d 'Ignore case when matching member names'
complete -c xc -n "__fish_xc_using_subcommand mv" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand mv" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand mv" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand mv" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand mv" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand mv" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand mv" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand grep" -l member -d 'Search only members matching this glob (repeatable)' -r
complete -c xc -n "__fish_xc_using_subcommand grep" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand grep" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand grep" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand grep" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand grep" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand grep" -s i -l ignore-case -d 'Match without regard to case'
complete -c xc -n "__fish_xc_using_subcommand grep" -s l -l files-with-matches -d 'Print only matching member names'
complete -c xc -n "__fish_xc_using_subcommand grep" -s c -l count -d 'Count matching lines for each member'
complete -c xc -n "__fish_xc_using_subcommand grep" -s n -l line-number -d 'Include line numbers'
complete -c xc -n "__fish_xc_using_subcommand grep" -s a -l text -d 'Search binary members too'
complete -c xc -n "__fish_xc_using_subcommand grep" -l nested -d 'Look inside nested archives with recognized archive suffixes'
complete -c xc -n "__fish_xc_using_subcommand grep" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand grep" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand grep" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand grep" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand grep" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand sum" -l hash -d 'The checksum to compute' -r -f -a "blake3\t''
crc32\t'What ZIP and gzip store. It finds accidents, not forgeries'
sha256\t''
sha3-256\t''
sha512\t''"
complete -c xc -n "__fish_xc_using_subcommand sum" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand sum" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand sum" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand sum" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand sum" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand sum" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand sum" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand sum" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand sum" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand sum" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand sum" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand sum" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand sum" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand sum" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand sum" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand sum" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand sum" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand sum" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand sum" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand diff" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand diff" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand diff" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand diff" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand diff" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand diff" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand diff" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand diff" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand diff" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand diff" -l content -d 'Show which lines of text files changed'
complete -c xc -n "__fish_xc_using_subcommand diff" -l read -d 'Read both archives, even where a manifest says what is in them'
complete -c xc -n "__fish_xc_using_subcommand diff" -l json -d 'Write one JSON document on stdout'
complete -c xc -n "__fish_xc_using_subcommand diff" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand diff" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand diff" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand diff" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand diff" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand find" -l hash -d 'Find files with the same contents as FILE, whatever they are called' -r -F
complete -c xc -n "__fish_xc_using_subcommand find" -l name -d 'Find members by path. Without a / in it, GLOB matches the last part of the path' -r
complete -c xc -n "__fish_xc_using_subcommand find" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand find" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand find" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand find" -s i -l ignore-case -d 'With --name, ignore case'
complete -c xc -n "__fish_xc_using_subcommand find" -l json -d 'Write one JSON document on stdout'
complete -c xc -n "__fish_xc_using_subcommand find" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand find" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand find" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand find" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand find" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand catalog" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand catalog" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand catalog" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand catalog" -l json -d 'Write one JSON document on stdout'
complete -c xc -n "__fish_xc_using_subcommand catalog" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand catalog" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand catalog" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand catalog" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand catalog" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -f -a "install" -d 'Add xc to the menus of file managers, for the current user'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -f -a "remove" -d 'Take xc out of the menus again'
complete -c xc -n "__fish_xc_using_subcommand desktop; and not __fish_seen_subcommand_from install remove run" -f -a "run" -d 'What the menus run'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l for -d 'Which ones. The default is all that this system can have' -r -f -a "finder\t'Quick Actions on macOS'
dolphin\t'Service menus of KDE'
nautilus\t'Scripts of GNOME Files'"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l open-archives -d 'Also open archives with xc when they are double-clicked (Linux). It says what opened them before, and `xc desktop remove` brings that back'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from install" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand desktop; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand list" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand list" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand list" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand list" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand list" -l sort -d 'Sort by name, size, or modification date' -r -f -a "name\t''
size\t''
date\t''"
complete -c xc -n "__fish_xc_using_subcommand list" -l format -d 'Print what a template says of each entry, such as \'{path}\\t{size}\'' -r
complete -c xc -n "__fish_xc_using_subcommand list" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand list" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand list" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand list" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand list" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand list" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand list" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand list" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand list" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand list" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand list" -l json -d 'Write a JSON array containing one index per archive'
complete -c xc -n "__fish_xc_using_subcommand list" -l jsonl -d 'Write a JSON line for each entry'
complete -c xc -n "__fish_xc_using_subcommand list" -s l -l long -d 'Show permissions, ownership, sizes, and dates'
complete -c xc -n "__fish_xc_using_subcommand list" -s h -l human-readable -d 'Show sizes in binary units (the terminal default)'
complete -c xc -n "__fish_xc_using_subcommand list" -l bytes -d 'Show exact byte counts even on a terminal'
complete -c xc -n "__fish_xc_using_subcommand list" -l tree -d 'Show the archive as an indented directory tree'
complete -c xc -n "__fish_xc_using_subcommand list" -s r -l reverse -d 'Reverse the listing order'
complete -c xc -n "__fish_xc_using_subcommand list" -s 0 -l null -d 'End each entry with a NUL byte instead of a line break, for xargs -0. Names are written as they are'
complete -c xc -n "__fish_xc_using_subcommand list" -l no-pager -d 'Do not page long terminal output'
complete -c xc -n "__fish_xc_using_subcommand list" -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand list" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand list" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand list" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand list" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand l" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand l" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand l" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand l" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand l" -l sort -d 'Sort by name, size, or modification date' -r -f -a "name\t''
size\t''
date\t''"
complete -c xc -n "__fish_xc_using_subcommand l" -l format -d 'Print what a template says of each entry, such as \'{path}\\t{size}\'' -r
complete -c xc -n "__fish_xc_using_subcommand l" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand l" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand l" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand l" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand l" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand l" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand l" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand l" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand l" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand l" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand l" -l json -d 'Write a JSON array containing one index per archive'
complete -c xc -n "__fish_xc_using_subcommand l" -l jsonl -d 'Write a JSON line for each entry'
complete -c xc -n "__fish_xc_using_subcommand l" -s l -l long -d 'Show permissions, ownership, sizes, and dates'
complete -c xc -n "__fish_xc_using_subcommand l" -s h -l human-readable -d 'Show sizes in binary units (the terminal default)'
complete -c xc -n "__fish_xc_using_subcommand l" -l bytes -d 'Show exact byte counts even on a terminal'
complete -c xc -n "__fish_xc_using_subcommand l" -l tree -d 'Show the archive as an indented directory tree'
complete -c xc -n "__fish_xc_using_subcommand l" -s r -l reverse -d 'Reverse the listing order'
complete -c xc -n "__fish_xc_using_subcommand l" -s 0 -l null -d 'End each entry with a NUL byte instead of a line break, for xargs -0. Names are written as they are'
complete -c xc -n "__fish_xc_using_subcommand l" -l no-pager -d 'Do not page long terminal output'
complete -c xc -n "__fish_xc_using_subcommand l" -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand l" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand l" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand l" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand l" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand ls" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand ls" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand ls" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand ls" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand ls" -l sort -d 'Sort by name, size, or modification date' -r -f -a "name\t''
size\t''
date\t''"
complete -c xc -n "__fish_xc_using_subcommand ls" -l format -d 'Print what a template says of each entry, such as \'{path}\\t{size}\'' -r
complete -c xc -n "__fish_xc_using_subcommand ls" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand ls" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand ls" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand ls" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand ls" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand ls" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand ls" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand ls" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand ls" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand ls" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand ls" -l json -d 'Write a JSON array containing one index per archive'
complete -c xc -n "__fish_xc_using_subcommand ls" -l jsonl -d 'Write a JSON line for each entry'
complete -c xc -n "__fish_xc_using_subcommand ls" -s l -l long -d 'Show permissions, ownership, sizes, and dates'
complete -c xc -n "__fish_xc_using_subcommand ls" -s h -l human-readable -d 'Show sizes in binary units (the terminal default)'
complete -c xc -n "__fish_xc_using_subcommand ls" -l bytes -d 'Show exact byte counts even on a terminal'
complete -c xc -n "__fish_xc_using_subcommand ls" -l tree -d 'Show the archive as an indented directory tree'
complete -c xc -n "__fish_xc_using_subcommand ls" -s r -l reverse -d 'Reverse the listing order'
complete -c xc -n "__fish_xc_using_subcommand ls" -s 0 -l null -d 'End each entry with a NUL byte instead of a line break, for xargs -0. Names are written as they are'
complete -c xc -n "__fish_xc_using_subcommand ls" -l no-pager -d 'Do not page long terminal output'
complete -c xc -n "__fish_xc_using_subcommand ls" -l help -d 'Print help'
complete -c xc -n "__fish_xc_using_subcommand ls" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand ls" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand ls" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand ls" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand info" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand info" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand info" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand info" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand info" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand info" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand info" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand info" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand info" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand info" -l json -d 'Print archive details as JSON instead of a human-readable report'
complete -c xc -n "__fish_xc_using_subcommand info" -l first-entries -d 'List the first entries too, as many as fit on the screen. This is what xc FILE does'
complete -c xc -n "__fish_xc_using_subcommand info" -l no-pager -d 'Do not page long terminal output'
complete -c xc -n "__fish_xc_using_subcommand info" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand info" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand info" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand info" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand info" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand i" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand i" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand i" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand i" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand i" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand i" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand i" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand i" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand i" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand i" -l json -d 'Print archive details as JSON instead of a human-readable report'
complete -c xc -n "__fish_xc_using_subcommand i" -l first-entries -d 'List the first entries too, as many as fit on the screen. This is what xc FILE does'
complete -c xc -n "__fish_xc_using_subcommand i" -l no-pager -d 'Do not page long terminal output'
complete -c xc -n "__fish_xc_using_subcommand i" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand i" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand i" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand i" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand i" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand cat" -l tail -d 'Write the last N bytes of each member' -r
complete -c xc -n "__fish_xc_using_subcommand cat" -l range -d 'Write an inclusive zero-based byte range A-B for each member' -r
complete -c xc -n "__fish_xc_using_subcommand cat" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand cat" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand cat" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand cat" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand cat" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand cat" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand cat" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand cat" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand cat" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand cat" -l pager -d 'Page text when stdout is a terminal'
complete -c xc -n "__fish_xc_using_subcommand cat" -l force -d 'Allow binary data on the terminal when using --pager'
complete -c xc -n "__fish_xc_using_subcommand cat" -l verify -d 'Verify the selected bytes against the archive manifest'
complete -c xc -n "__fish_xc_using_subcommand cat" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand cat" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand cat" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand cat" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand cat" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand view" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand view" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand view" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand view" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand view" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand view" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand view" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand view" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand view" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand view" -l force -d 'Allow binary data on the terminal'
complete -c xc -n "__fish_xc_using_subcommand view" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand view" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand view" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand view" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand view" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand browse" -s C -l directory -d 'Extract marked members into this directory (default: current directory)' -r -F
complete -c xc -n "__fish_xc_using_subcommand browse" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand browse" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand browse" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand browse" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand browse" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand browse" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand browse" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand browse" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand browse" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand browse" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand extract" -s C -l directory -d 'Use this destination instead of choosing one automatically' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l on-conflict -d 'Choose the conflict policy by name, overriding extract.on-conflict' -r -f -a "ask\t'Ask on a terminal; otherwise stop at the first conflict'
overwrite\t''
skip\t''
keep-newer\t''
rename\t''
backup\t''"
complete -c xc -n "__fish_xc_using_subcommand extract" -l expect -d 'Extract only if the archive has this digest: sha256:HEX, sha512:HEX or blake3:HEX' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l sums -d 'Extract only if the archive matches its line in this file, such as SHA256SUMS' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l sig -d 'Extract only if this signature of the archive is good: a .minisig, or the .manifest.sig of xc' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l by -d 'Who must have signed: a trusted signer, a public key file or a minisign public key' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l size-hint -d 'Expected number of archive bytes when reading a pipe' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l strip-components -d 'Drop this many leading path components from each member name' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand extract" -l max-ratio -d 'Stop if the files would be more than N times the archive\'s size, once past 1 GiB (default 1000; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l max-entries -d 'Stop past N members (default 1000000; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l max-size -d 'Stop if the files would pass SIZE, such as 500G (default: the destination\'s free space; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l max-depth -d 'Stop at a member more than N levels deep (default 256; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand extract" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand extract" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand extract" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand extract" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand extract" -l dry-run -d 'Show what would be written, replaced, skipped or refused, without writing anything'
complete -c xc -n "__fish_xc_using_subcommand extract" -l here -d 'Extract into the current directory, the same as -C '
complete -c xc -n "__fish_xc_using_subcommand extract" -l overwrite -d 'Replace existing files when they conflict with archive members'
complete -c xc -n "__fish_xc_using_subcommand extract" -l skip-existing -d 'Keep existing files and continue extracting other members'
complete -c xc -n "__fish_xc_using_subcommand extract" -l keep-newer -d 'Replace an existing entry only if the archive\'s copy is newer'
complete -c xc -n "__fish_xc_using_subcommand extract" -l rename -d 'Keep both versions, naming the incoming file like a (2).txt'
complete -c xc -n "__fish_xc_using_subcommand extract" -l backup -d 'Replace existing files after saving them under a name like a.txt~'
complete -c xc -n "__fish_xc_using_subcommand extract" -l skip-identical -d 'Leave byte-for-byte identical files untouched, regardless of policy'
complete -c xc -n "__fish_xc_using_subcommand extract" -l sync -d 'Afterwards, remove what the archive doesn\'t have from the folders it holds'
complete -c xc -n "__fish_xc_using_subcommand extract" -l keep-partial -d 'After an error or Ctrl-C, keep what was extracted instead of undoing it'
complete -c xc -n "__fish_xc_using_subcommand extract" -l salvage -d 'Extract what can be read of a damaged archive, and name what is lost'
complete -c xc -n "__fish_xc_using_subcommand extract" -l keep -d 'Keep an archive given by its URL, in the current folder'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-verify -d 'Skip digest checks against a detached or embedded manifest'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-sandbox -d 'Do not limit what xc can reach while it extracts. See docs/security.md'
complete -c xc -n "__fish_xc_using_subcommand extract" -l keep-mac-metadata -d 'Keep AppleDouble and Finder metadata when unpacking ZIPs'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-xattrs -d 'Don\'t restore the extended attributes that a tar holds'
complete -c xc -n "__fish_xc_using_subcommand extract" -l acls -d 'Restore the access control lists that a tar holds. Linux only'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-input -d 'Never prompt for a conflict, even on a terminal'
complete -c xc -n "__fish_xc_using_subcommand extract" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand extract" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand extract" -l re-root -d 'Drop the parent of each selected member or subtree'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-limits -d 'Turn off every limit against archive bombs. Only for archives you trust'
complete -c xc -n "__fish_xc_using_subcommand extract" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand extract" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand extract" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand extract" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand extract" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand extract" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand extract" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand x" -s C -l directory -d 'Use this destination instead of choosing one automatically' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l on-conflict -d 'Choose the conflict policy by name, overriding extract.on-conflict' -r -f -a "ask\t'Ask on a terminal; otherwise stop at the first conflict'
overwrite\t''
skip\t''
keep-newer\t''
rename\t''
backup\t''"
complete -c xc -n "__fish_xc_using_subcommand x" -l expect -d 'Extract only if the archive has this digest: sha256:HEX, sha512:HEX or blake3:HEX' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l sums -d 'Extract only if the archive matches its line in this file, such as SHA256SUMS' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l sig -d 'Extract only if this signature of the archive is good: a .minisig, or the .manifest.sig of xc' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l by -d 'Who must have signed: a trusted signer, a public key file or a minisign public key' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l size-hint -d 'Expected number of archive bytes when reading a pipe' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l strip-components -d 'Drop this many leading path components from each member name' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand x" -l max-ratio -d 'Stop if the files would be more than N times the archive\'s size, once past 1 GiB (default 1000; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l max-entries -d 'Stop past N members (default 1000000; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l max-size -d 'Stop if the files would pass SIZE, such as 500G (default: the destination\'s free space; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l max-depth -d 'Stop at a member more than N levels deep (default 256; 0 turns it off)' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand x" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand x" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand x" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand x" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand x" -l dry-run -d 'Show what would be written, replaced, skipped or refused, without writing anything'
complete -c xc -n "__fish_xc_using_subcommand x" -l here -d 'Extract into the current directory, the same as -C '
complete -c xc -n "__fish_xc_using_subcommand x" -l overwrite -d 'Replace existing files when they conflict with archive members'
complete -c xc -n "__fish_xc_using_subcommand x" -l skip-existing -d 'Keep existing files and continue extracting other members'
complete -c xc -n "__fish_xc_using_subcommand x" -l keep-newer -d 'Replace an existing entry only if the archive\'s copy is newer'
complete -c xc -n "__fish_xc_using_subcommand x" -l rename -d 'Keep both versions, naming the incoming file like a (2).txt'
complete -c xc -n "__fish_xc_using_subcommand x" -l backup -d 'Replace existing files after saving them under a name like a.txt~'
complete -c xc -n "__fish_xc_using_subcommand x" -l skip-identical -d 'Leave byte-for-byte identical files untouched, regardless of policy'
complete -c xc -n "__fish_xc_using_subcommand x" -l sync -d 'Afterwards, remove what the archive doesn\'t have from the folders it holds'
complete -c xc -n "__fish_xc_using_subcommand x" -l keep-partial -d 'After an error or Ctrl-C, keep what was extracted instead of undoing it'
complete -c xc -n "__fish_xc_using_subcommand x" -l salvage -d 'Extract what can be read of a damaged archive, and name what is lost'
complete -c xc -n "__fish_xc_using_subcommand x" -l keep -d 'Keep an archive given by its URL, in the current folder'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-verify -d 'Skip digest checks against a detached or embedded manifest'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-sandbox -d 'Do not limit what xc can reach while it extracts. See docs/security.md'
complete -c xc -n "__fish_xc_using_subcommand x" -l keep-mac-metadata -d 'Keep AppleDouble and Finder metadata when unpacking ZIPs'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-xattrs -d 'Don\'t restore the extended attributes that a tar holds'
complete -c xc -n "__fish_xc_using_subcommand x" -l acls -d 'Restore the access control lists that a tar holds. Linux only'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-input -d 'Never prompt for a conflict, even on a terminal'
complete -c xc -n "__fish_xc_using_subcommand x" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand x" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand x" -l re-root -d 'Drop the parent of each selected member or subtree'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-limits -d 'Turn off every limit against archive bombs. Only for archives you trust'
complete -c xc -n "__fish_xc_using_subcommand x" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand x" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand x" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand x" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand x" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand x" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand x" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand compress" -s o -l output -d 'Write a single input to this path instead of deriving its name' -r -F
complete -c xc -n "__fish_xc_using_subcommand compress" -s f -l format -d 'Choose a codec instead of using the output suffix or the zstd default' -r -f -a "gz\t''
bz2\t''
bz3\t'Experimental bzip3 stream (requires the experimental-bzip3 feature)'
xz\t''
zst\t''
lz4\t''"
complete -c xc -n "__fish_xc_using_subcommand compress" -l level -d 'Override the codec\'s default compression level. See xc help levels' -r
complete -c xc -n "__fish_xc_using_subcommand compress" -s T -l threads -d 'Use at most N compression and hashing workers (default: one per processor)' -r
complete -c xc -n "__fish_xc_using_subcommand compress" -l memory-limit -d 'Keep compression memory under SIZE, such as 512M (default: half the memory limit, at most 2G)' -r
complete -c xc -n "__fish_xc_using_subcommand compress" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand compress" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand compress" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand compress" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand compress" -s c -l stdout -d 'Write to stdout. With several inputs, concatenate the streams in order'
complete -c xc -n "__fish_xc_using_subcommand compress" -s k -l keep -d 'Keep the input files (the default)'
complete -c xc -n "__fish_xc_using_subcommand compress" -l rm -d 'Remove each input after verifying its named output'
complete -c xc -n "__fish_xc_using_subcommand compress" -l overwrite -d 'Replace an existing output after processing succeeds'
complete -c xc -n "__fish_xc_using_subcommand compress" -l fast -d 'Compress quickly, for a larger result'
complete -c xc -n "__fish_xc_using_subcommand compress" -l balanced -d 'Compress well in reasonable time'
complete -c xc -n "__fish_xc_using_subcommand compress" -l smallest -d 'Compress as small as is practical, which can take long. See xc help presets'
complete -c xc -n "__fish_xc_using_subcommand compress" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand compress" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand compress" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand compress" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand compress" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand decompress" -s o -l output -d 'Write a single input to this path instead of deriving its name' -r -F
complete -c xc -n "__fish_xc_using_subcommand decompress" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand decompress" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand decompress" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand decompress" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand decompress" -s c -l stdout -d 'Write to stdout. With several inputs, concatenate the streams in order'
complete -c xc -n "__fish_xc_using_subcommand decompress" -s k -l keep -d 'Keep the input files (the default)'
complete -c xc -n "__fish_xc_using_subcommand decompress" -l rm -d 'Remove each input after verifying its named output'
complete -c xc -n "__fish_xc_using_subcommand decompress" -l overwrite -d 'Replace an existing output after processing succeeds'
complete -c xc -n "__fish_xc_using_subcommand decompress" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand decompress" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand decompress" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand decompress" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand decompress" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand test" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand test" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand test" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand test" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand test" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand test" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand test" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand test" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand test" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand test" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand test" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand test" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand test" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand test" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand test" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand test" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand test" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand test" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand test" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand test" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand test" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand t" -l glob -d 'Match a glob against archive paths. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand t" -l exclude -d 'Leave out what matches this name or glob, with everything below it. One without a / matches at any depth. May be repeated' -r
complete -c xc -n "__fish_xc_using_subcommand t" -l exclude-from -d 'Read exclusions from a file, one on each line' -r -F
complete -c xc -n "__fish_xc_using_subcommand t" -l encoding -d 'Read names in this encoding instead of guessing' -r -f -a "utf8\t''
cp437\t''
cp866\t''
shift-jis\t''
gbk\t''"
complete -c xc -n "__fish_xc_using_subcommand t" -l password-file -d 'Read one password from a file. A final newline is optional' -r -F
complete -c xc -n "__fish_xc_using_subcommand t" -l password-fd -d 'Read the password from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand t" -l identity -d 'Open an age-encrypted archive with this key: a name from xc key list, or a file of age identities as age-keygen writes it. Repeat for more. By default xc tries its own keys' -r -F
complete -c xc -n "__fish_xc_using_subcommand t" -l identity-fd -d 'Read age identities from an already-open descriptor' -r
complete -c xc -n "__fish_xc_using_subcommand t" -l progress -d 'Control progress on stderr (default: auto)' -r -f -a "auto\t'Show a live display when stderr is a terminal'
always\t'Also log progress when stderr is redirected'
plain\t'Print periodic, screen-reader-friendly sentences without redraws'
never\t'Do not show progress'
json\t'Write the suite\'s NDJSON events to stderr instead (docs/events.md)'"
complete -c xc -n "__fish_xc_using_subcommand t" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand t" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand t" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand t" -s i -l ignore-case -d 'Ignore case when matching names and patterns'
complete -c xc -n "__fish_xc_using_subcommand t" -l allow-empty -d 'Do not fail when a name or glob matches nothing'
complete -c xc -n "__fish_xc_using_subcommand t" -l json -d 'Write what was done as one JSON document on stdout. See docs/json.md'
complete -c xc -n "__fish_xc_using_subcommand t" -l jsonl -d 'Write a JSON line for each entry and warning, and one for the whole at the end'
complete -c xc -n "__fish_xc_using_subcommand t" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand t" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand t" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand t" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand t" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand worker" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand worker" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand worker" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand worker" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand worker" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand worker" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand worker" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand worker" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand config" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand config" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand config" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand config" -l json -d 'Print the settings as JSON'
complete -c xc -n "__fish_xc_using_subcommand config" -l path -d 'Print only the configuration file\'s path'
complete -c xc -n "__fish_xc_using_subcommand config" -l example -d 'Print a configuration file with every setting explained'
complete -c xc -n "__fish_xc_using_subcommand config" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand config" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand config" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand config" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand config" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand doctor" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand doctor" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand doctor" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand doctor" -l json -d 'Print it as JSON, without paths'
complete -c xc -n "__fish_xc_using_subcommand doctor" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand doctor" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand doctor" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand doctor" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand doctor" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xc -n "__fish_xc_using_subcommand help" -l warnings-file -d 'Write every warning to a new file' -r -F
complete -c xc -n "__fish_xc_using_subcommand help" -l color -d 'Control terminal color (default: auto)' -r -f -a "auto\t''
always\t''
never\t''"
complete -c xc -n "__fish_xc_using_subcommand help" -l error-format -d 'Write the error that ends a command as text or as a line of JSON' -r -f -a "text\t''
json\t''"
complete -c xc -n "__fish_xc_using_subcommand help" -s q -l quiet -d 'Hide progress and routine messages. Errors and warning summaries still print'
complete -c xc -n "__fish_xc_using_subcommand help" -s v -l verbose -d 'Print processed entries to stderr. Repeat to explain decisions'
complete -c xc -n "__fish_xc_using_subcommand help" -l strict -d 'Fail if the operation encounters any warnings'
complete -c xc -n "__fish_xc_using_subcommand help" -l no-config -d 'Ignore the configuration file. XC_* variables still apply'
complete -c xc -n "__fish_xc_using_subcommand help" -s h -l help -d 'Print help (see more with \'--help\')'
# Paths in an archive (xc __complete).
function __fish_xc_in_archive
    set -l words (commandline -opc)
    set -l word (commandline -ct | string unescape)
    set -g __fish_xc_members (command xc __complete words $words[2..-1] "$word" 2>/dev/null)
end
complete -c xc -n __fish_xc_in_archive -f -a '$__fish_xc_members'
