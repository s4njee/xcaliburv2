# Print an optspec for argparse to handle cmd's options that are independent of any subcommand.
function __fish_xxbackup_global_optspecs
    string join \n repo= password-file= password-command= identity= cache-dir= retry-lock= limit-upload= limit-download= requests json q/quiet v/verbose help-llm h/help V/version
end

function __fish_xxbackup_needs_command
    # Figure out if the current invocation already has a command.
    set -l cmd (commandline -opc)
    set -e cmd[1]
    argparse -s (__fish_xxbackup_global_optspecs) -- $cmd 2>/dev/null
    or return
    if set -q argv[1]
        # Also print the command, so this can be used to figure out what it is.
        echo $argv[1]
        return 1
    end
    return 0
end

function __fish_xxbackup_using_subcommand
    set -l cmd (__fish_xxbackup_needs_command)
    test -z "$cmd"
    and return 1
    contains -- $cmd[1] $argv
end

complete -c xxbackup -n "__fish_xxbackup_needs_command" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -l help-llm -d 'Print how to use xxbackup, written for a language model'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -s V -l version -d 'Print version'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "init" -d 'Create a repository'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "backup" -d 'Back up files and directories'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "snapshots" -d 'List and filter snapshots'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "ls" -d 'List files in a snapshot'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "find" -d 'Search snapshots for files by name, digest, size or time'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "diff" -d 'Compare two snapshots'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "mount" -d 'Show snapshots as folders, and every version of each file (Linux)'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "dump" -d 'Write a file or directory from a snapshot to standard output'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "restore" -d 'Restore a snapshot or selected paths'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "export" -d 'Copy a snapshot into another repository, for tar alone'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "tapes" -d 'List the snapshots that this computer has written to tapes'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "plan" -d 'Check, import, export or compare the daemon\'s backup plans'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "rewrite" -d 'Take files out of snapshots, such as a password that was saved by accident'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "copy" -d 'Copy snapshots into another repository, which keeps its own keys'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "replicate" -d 'Keep a second copy of the whole repository up to date'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "import-tar" -d 'Make a snapshot of what is in a tar'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "check" -d 'Verify repository structure and stored data'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "drill" -d 'Try a restore: bring files back to a temporary folder, compare them and delete them'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "forget" -d 'Remove snapshots, by name or with rules for what to keep'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "prune" -d 'Free the space of data that no snapshot needs'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "repair" -d 'Bring a damaged repository back to use'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "key" -d 'Manage keys'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "serve" -d 'Serve repositories to a client over standard input and output, for ssh'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "role" -d 'Print access policies that let a computer do only its part'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "stats" -d 'Show what snapshots take, save and add'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "daemon" -d 'Run backups in the background with xxbackupd'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "unlock" -d 'Remove stale repository locks'
complete -c xxbackup -n "__fish_xxbackup_needs_command" -f -a "fake-job" -d 'Simulate a backup to test progress and exit codes without accessing files'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l encryption -d 'How the repository is encrypted' -r -f -a "age\t'Encrypt with age and open with a password'
off\t'Anyone who can read the repository can read the backups'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l compression -d 'How parts are compressed' -r -f -a "auto\t'Compress unless the content does not get smaller'
zstd\t'Always compress'
off\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l recovery-kit -d 'Write a page to print, with the key and what to do with it, to the new FILE (HTML)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l object-lock -d 'Make S3 refuse to delete what a restore needs. The bucket must have Object Lock' -r -f -a "governance\t'People with a special permission can still delete'
compliance\t'Nobody can delete, not even the owner of the account'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l retain -d 'For how many days after an upload, or after the last `prune` for what is still in use (30d)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand init" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l files-from -d 'Also back up the paths in FILE, one per line (- for standard input)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l files-from-raw -d 'The same with a NUL byte after each path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l stdin-filename -d 'The name of that file in the snapshot' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l app -d 'Also back up a database or the volumes of a container, with KIND postgres, mysql, sqlite or container and options such as db=NAME, file=PATH, container=NAME, host=HOST and user=NAME' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l sign -d 'Sign the snapshot with the key in FILE, which `key signing` makes [environment: XXB_SIGNING_KEY]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s e -l exclude -d 'Leave out what matches PATTERN (gitignore syntax, or re:REGEX)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l iexclude -d 'The same without regard to case' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l exclude-file -d 'Read patterns from FILE, one per line' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l exclude-if-present -d 'Leave out what is in directories with a file NAME that starts with HEADER' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l exclude-larger-than -d 'Leave out files larger than SIZE (500M, 2G)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l exclude-preset -d 'Leave out well-known names: caches, trash or node_modules' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l fs-snapshot -d 'Read the files from a snapshot of their file system, so that all are from one moment: btrfs, zfs, lvm, or auto for what there is (Linux)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l run-before -d 'Run a shell command first. If it fails there is no backup' -r -f -a "(__fish_complete_command)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l run-after -d 'Run a shell command at the end, also after a failure. XXB_STATUS has the result' -r -f -a "(__fish_complete_command)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l run-on-error -d 'Run a shell command if the backup fails. XXB_ERROR has the reason' -r -f -a "(__fish_complete_command)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l hook-timeout -d 'How long each of these commands may take' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l host -d 'The host in the snapshot, if not this computer\'s name' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l tag -d 'Add tags' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l description -d 'Add a description' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l parent -d 'The snapshot that this one follows, if not the newest of its group' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l group-by -d 'What snapshots share to follow each other: host, paths, tags' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l time -d 'The time in the snapshot, if not now' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l files-cache -d 'How to see that a file did not change: ctime,size,inode, mtime,size,inode, size, or off to read all' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l threads -d 'Threads that read files [default: one per processor]' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l stdin -d 'Back up standard input as one file'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l stdin-from-command -d 'Run the command after -- and back up its output. If it fails there is no snapshot'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l exclude-caches -d 'Leave out what is in directories with a valid CACHEDIR.TAG'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s x -l one-file-system -d 'Do not enter other file systems'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l numeric-ids -d 'Store the numbers of owners and not their names'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l read-special -d 'Store the content of named pipes and block devices'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l standalone -d 'Store every file whole and new, so that tar alone unpacks each part. Takes the full space'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s n -l dry-run -d 'Show what a backup would do and store nothing'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand backup" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l latest -d 'Only the N newest of each group' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l group-by -d 'Show groups that share host, paths or tags' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s c -l compact -d 'Show one short line per snapshot'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand snapshots" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s R -l recursive -d 'Also list what is in the directories below'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s l -l long -d 'Show mode, owner, size and time'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand ls" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l hash -d 'Find files with this BLAKE3 digest' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l type -d 'Find only this type' -r -f -a "file\t''
dir\t''
symlink\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l min-size -d 'Find files of SIZE (500M, 2G) or more' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l max-size -d 'Find files of SIZE or less' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l newer -d 'Find what was changed at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l older -d 'Find what was changed at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l snapshot -d 'Search only this snapshot' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s i -l ignore-case -d 'Match patterns without regard to case'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand find" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l metadata -d 'Also list what has only another time, owner, mode or attribute'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand diff" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l allow-other -d 'Let other users in, each as far as the modes of the files allow'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l no-lock -d 'Do not lock the repository, for one that cannot be written to. Prune can then take files away'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand mount" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l archive -d 'Write an archive, as for a directory [default for directories: tar]' -r -f -a "tar\t''
tar.zst\t''
zip\t'Needs room for the files in the directory for temporary files'
7z\t'The same'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l no-lock -d 'Do not lock the repository, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand dump" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s t -l target -d 'Restore below DIR, which is made if needed' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s i -l include -d 'Restore only what matches PATTERN' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s e -l exclude -d 'Leave out what matches PATTERN' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l overwrite -d 'What to do with files that are there' -r -f -a "never\t'Files that are there stay'
if-changed\t'Replace files whose size or time differs, also to complete a restore'
if-newer\t'Replace files that are older than in the snapshot'
always\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l threads -d 'Threads that write files [default: one per processor]' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l thaw -d 'Ask for what is in cold storage, such as Glacier, and wait for it. The storage service charges for this' -r -f -a "bulk\t'Within 12 hours, or 48 for Deep Archive. The cheapest'
standard\t'Within 5 hours, 12 for Deep Archive or 15 for Azure'
expedited\t'Within minutes, or an hour for Azure. Deep Archive does not have it'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l thaw-days -d 'How many days S3 keeps what --thaw brought back' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l delete -d 'Remove what the snapshot does not have from the restored directories'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l verify -d 'Read each restored file again and compare its digest'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l numeric-ids -d 'As root, use the numbers of owners and not their names'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s n -l dry-run -d 'Show what a restore would do and write nothing'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l no-lock -d 'Do not lock the repository, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand restore" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l to-tape -d 'Write a new repository with the snapshot as one tar to the tape in DEVICE, behind what is there (Linux; use /dev/nst0 and not /dev/st0, which rewinds)' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l label -d 'The label of the tar on the tape, if not the repository and the snapshot' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l catalog -d 'Keep the list of tapes in FILE [tapes.jsonl in /var/lib/xxbackup or ~/.local/state/xxbackup]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l encryption -d 'How a new repository is encrypted' -r -f -a "age\t'Encrypt with age and open with a password'
off\t'Anyone who can read the repository can read the backups'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l compression -d 'How the parts of a new repository are compressed' -r -f -a "auto\t'Compress unless the content does not get smaller'
zstd\t'Always compress'
off\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l dest-password-file -d 'Read the password of DEST from FILE' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l overwrite-tape -d 'Write from the start of the tape. Everything on it is lost'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l no-verify -d 'Do not read the tape back'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l standalone -d 'Store every file whole, so that tar alone unpacks each part. This is always so'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l no-lock -d 'Do not lock the repository that is read, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand export" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l catalog -d 'Read the list in FILE [tapes.jsonl in /var/lib/xxbackup or ~/.local/state/xxbackup]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand tapes" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -f -a "validate" -d 'Look for mistakes in plan files. This needs no daemon'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -f -a "import" -d 'Give plan files to the daemon. The name of the file is that of the plan'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -f -a "export" -d 'Show the files of the daemon\'s plans, or write them to a folder'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and not __fish_seen_subcommand_from validate import export diff" -f -a "diff" -d 'Show what importing plan files would change. Exit code 3 if something would'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from validate" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from import" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l to -d 'Write a file for each plan into this folder. Existing files stay as they are' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from export" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand plan; and __fish_seen_subcommand_from diff" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s e -l exclude -d 'Take out what matches the pattern, as with backup' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l iexclude -d 'The same without regard to case' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l exclude-file -d 'Take out what the patterns in FILE match' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l exclude-larger-than -d 'Take out files larger than SIZE' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l sign -d 'Rewrite the snapshots that the key in FILE has signed, and not the others' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s n -l dry-run -d 'Show how much would go from each snapshot'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l forget -d 'Forget the snapshots that were replaced. Without this they stay'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand rewrite" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l encryption -d 'How a new repository is encrypted' -r -f -a "age\t'Encrypt with age and open with a password'
off\t'Anyone who can read the repository can read the backups'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l compression -d 'How the parts of a new repository are compressed' -r -f -a "auto\t'Compress unless the content does not get smaller'
zstd\t'Always compress'
off\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l dest-password-file -d 'Read the password of DEST from FILE' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l no-lock -d 'Do not lock the repository that is read, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand copy" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l every -d 'Go on until interrupted, and look for new snapshots after each TIME (30s, 10m, 1h)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s n -l dry-run -d 'Show what would be copied'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l no-lock -d 'Do not lock the repository that is read, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand replicate" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l sign -d 'Sign the snapshot with the key in FILE, which `key signing` makes [environment: XXB_SIGNING_KEY]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l host -d 'The host in the snapshot, if not this computer\'s name' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l tag -d 'Add tags' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l description -d 'Add a description' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l time -d 'The time in the snapshot, if not now' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand import-tar" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l read-data-subset -d 'Read only some parts: share N of M (1/7), or a random percentage (5%)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l signatures -d 'Also require that a public key in FILE has signed each snapshot' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l read-data -d 'Also read and verify the content of all parts'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l storage -d 'Only compare the stored parts with their public checksums. Needs no password'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l no-lock -d 'Do not lock the repository, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand check" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l files -d 'Restore at most N files, chosen at random [default: 100]' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l size -d 'Which together have at most SIZE [default: 1G]' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l scratch -d 'Make the temporary folder in DIR and not where the system has them' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l command -d 'Then run a command with sh in the folder with the restored files. It has to succeed' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l timeout -d 'How long the command may run [default: 1h]' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l full -d 'Restore the whole snapshot, and not only some files'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l no-lock -d 'Do not lock the repository, for one that cannot be written to'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand drill" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s l -l keep-last -d 'Keep the N newest snapshots (or unlimited)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s H -l keep-hourly -d 'Keep the newest snapshot of each of the last N hours that have one' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s d -l keep-daily -d 'The same for days' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s w -l keep-weekly -d 'The same for weeks, which start on Monday' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s m -l keep-monthly -d 'The same for months' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s y -l keep-yearly -d 'The same for years' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within -d 'Keep all snapshots of the last TIME (2y5m7d3h) before the newest' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within-hourly -d 'Keep the newest snapshot of each hour in that TIME' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within-daily -d 'The same for days' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within-weekly -d 'The same for weeks' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within-monthly -d 'The same for months' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-within-yearly -d 'The same for years' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l keep-tag -d 'Keep snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l group-by -d 'Apply the rules to each group that shares host, paths or tags ("" for one group)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l max-unused -d 'Pack parts again when more than this share of all data is of no use (or unlimited). Snapshots that used such a part get new IDs' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l grace -d 'Delete data this long after a prune found it to be of no use. 0s deletes at once' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l unsafe-allow-remove-all -d 'Forget all snapshots that --host, --tag, --path or the times select'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s n -l dry-run -d 'Show what would be forgotten and why the others stay'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l prune -d 'Run prune afterwards'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand forget" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l max-unused -d 'Pack parts again when more than this share of all data is of no use (or unlimited). Snapshots that used such a part get new IDs' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l grace -d 'Delete data this long after a prune found it to be of no use. 0s deletes at once' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s n -l dry-run -d 'Show what would be done'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand prune" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -f -a "index" -d 'Make lost indexes of parts again'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and not __fish_seen_subcommand_from index snapshots" -f -a "snapshots" -d 'Replace damaged snapshots by some that have all that can be saved, and list the files that cannot'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -s n -l dry-run -d 'Show what would be done'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from index" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l sign -d 'Repair the snapshots that the key in FILE has signed, and not the others' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -s n -l dry-run -d 'Show what would be done, and which files are lost'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l read-data -d 'Read all parts in full, to also find data that has changed'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l forget -d 'Forget the damaged snapshots. Without this they stay'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand repair; and __fish_seen_subcommand_from snapshots" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "list" -d 'List the keys that open the repository'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "add" -d 'Add a password, or people who can open the repository with their own age key'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "remove" -d 'Remove a key. Who used it before may have kept what it opens'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "passwd" -d 'Replace the password'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "rotate" -d 'Replace the key that encrypts the data, for all that is stored from now on'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "rewrite" -d 'Encrypt what is stored already for the new key, after `key rotate`'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "export" -d 'Write a recovery kit: a page to print, with the key and what to do with it (HTML)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and not __fish_seen_subcommand_from list add remove passwd rotate rewrite export signing" -f -a "signing" -d 'Create the key with which this computer signs snapshots, and show its public key'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from list" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l recipient -d 'Let the owner of this public key in, instead of adding a password' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l new-password-file -d 'Read the new password from the one line of FILE' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from add" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l new-password-file -d 'Read the new password from the one line of FILE' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from passwd" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l recipient -d 'Let the owner of this public key in, instead of the password' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l new-password-file -d 'Take the new password from the one line of FILE, instead of the one there is' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l sign -d 'With --rewrite, sign the snapshots again that the key in FILE has signed' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l rewrite -d 'Also encrypt all that is stored already for the new key, as `key rewrite` does'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l remove-others -d 'Remove all other keys. Their owners cannot open the repository any more'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rotate" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l sign -d 'Sign the snapshots again that the key in FILE has signed' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -s n -l dry-run -d 'Only say how much it is'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from rewrite" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from export" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand key; and __fish_seen_subcommand_from signing" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l restrict-to-path -d 'Serve only repositories in DIR. Can be given several times' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l quota -d 'Refuse new data when the repository has SIZE (500G, 2T)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l udp-ports -d 'Also take data over UDP on one of these ports (47100-47109), one for each client. Clients ask for it with ssh+udp:// or iroh+udp:// in the address' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l allow -d 'Let the computer with this ID in. Can be given several times' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l port -d 'The UDP port to listen on, if not any' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l append-only -d 'Delete nothing, and let no snapshot be forgotten'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l read-only -d 'Change nothing. Clients need --no-lock'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l id -d 'Print the ID by which other computers know this one, and end'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l listen -d 'Wait for computers that connect by the ID of this one, also through routers and without ssh. Their address is iroh://ID/PATH'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l direct -d 'Use no lookup and no relay of others. The address is iroh://ID@HOST:PORT/PATH then'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand serve" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and not __fish_seen_subcommand_from print" -f -a "print" -d 'Print what gives a computer one role in the repository: an IAM policy for s3://, or a line for authorized_keys on the server for ssh://'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l ssh-key -d 'The public key of the client, for ssh://' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l object-lock -d 'Allow what a repository with --object-lock needs'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand role; and __fish_seen_subcommand_from print" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l by -d 'Also show a line for each of these' -r -f -a "host\t''
snapshot\t'Also shows how the repository grew'"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l host -d 'Only snapshots of this host' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l tag -d 'Only snapshots with all of these tags ("" for those without)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l path -d 'Only snapshots of this path' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l after -d 'Only snapshots made at TIME or later' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l before -d 'Only snapshots made at TIME or earlier' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand stats" -s h -l help -d 'Print help (see more with \'--help\')'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l system -d 'Speak to the daemon of the whole computer, not to that of this user'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "status" -d 'Show whether the daemon runs and what it does'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "repositories" -d 'List the repositories that the daemon knows'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "add" -d 'Save the repository of --repo and its password options under NAME'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "remove" -d 'Forget a repository. Nothing in it changes'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "backup" -d 'Start a backup that goes on without this command'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "plans" -d 'List the plans, when they run next and when their backups last succeeded'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "run" -d 'Run a plan now, whatever its schedule and conditions'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "drill" -d 'Try to restore from each destination of a plan now'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "notify" -d 'Send a test message to a channel of notify.toml'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "jobs" -d 'List the jobs that wait or run and the last that ended'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "history" -d 'List jobs that ended, the newest first'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "watch" -d 'Show what jobs do. With JOB until that one ends'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and not __fish_seen_subcommand_from status repositories add remove backup plans run drill notify jobs history watch cancel" -f -a "cancel" -d 'Stop a job. A backup goes on from there the next time'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from status" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from repositories" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from add" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from remove" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l follow -d 'Show what the backup does until it ends'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from backup" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from plans" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l follow -d 'Show what the backups do until they end'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from run" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l follow -d 'Show what the drills do until they end'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from drill" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from notify" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from jobs" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l limit -d 'No more than this' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from history" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from watch" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand daemon; and __fish_seen_subcommand_from cancel" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l remove-all -d 'Remove every lock. Safe only when nothing else uses the repository'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand unlock" -s h -l help -d 'Print help'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l outcome -d 'Simulated job outcome' -r -f -a "success\t''
partial\t''
failed\t''
cancelled\t''"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l repo -d 'Repository: a directory, s3://BUCKET/PREFIX, azure://ACCOUNT/CONTAINER/PREFIX, gs://BUCKET/PREFIX, b2://BUCKET/PREFIX?id=ID, swift://CONTAINER/PREFIX, webdav+https://HOST/PATH, rclone://REMOTE/PATH, sftp://USER@HOST/PATH, ssh://USER@HOST/PATH or iroh://ID/PATH with xxbackup there [environment: XXB_REPO]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l password-file -d 'Read the password from the one line of FILE [environment: XXB_PASSWORD_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l password-command -d 'Read the password from COMMAND\'s stdout' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l identity -d 'Open the repository with the age identities or recovery key in FILE [environment: XXB_IDENTITY_FILE]' -r -F
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l cache-dir -d 'Keep caches in DIR [environment: XXB_CACHE_DIR]' -r -f -a "(__fish_complete_directories)"
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l retry-lock -d 'Wait up to TIME (90s, 5m, 2h) for others that use the repository' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l limit-upload -d 'Send at most SIZE per second to the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l limit-download -d 'Read at most SIZE per second from the repository (500K, 2M)' -r
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l requests -d 'Say at the end how many requests the storage service got, which it may charge for'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -l json -d 'Print JSON to stdout: a line per job event, or one document for a list'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s q -l quiet -d 'Suppress human-readable progress and summaries'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s v -l verbose -d 'Show job phases (-vv also shows individual entries)'
complete -c xxbackup -n "__fish_xxbackup_using_subcommand fake-job" -s h -l help -d 'Print help'
