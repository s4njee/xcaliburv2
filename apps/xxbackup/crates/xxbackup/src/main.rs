//! The CLI consumes the same job stream as the daemon.

// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(println)]
extern crate x_term;

mod browse;
mod cli;
mod daemon;
mod fake;
mod output;
mod plan;

use clap::{ArgMatches, FromArgMatches};
use cli::{KeyCommand, Options, Outcome, Select};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, IsTerminal, Write};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use xb_core::drill::DrillOptions;
use xb_core::dump::{self, Archive};
use xb_core::engine::{self, Access, BackupOptions, CheckOptions, ImportOptions};
use xb_core::hooks::Hooks;
use xb_core::job::{
    Answer, Error, ErrorKind, Event, JobControl, JobHandle, JobPath, QuestionKind, Reporter,
    Request, Result, Secret, Status,
};
use xb_core::keys::{self, Prompts, Way};
use xb_core::prune::PruneOptions;
use xb_core::repair::RepairOptions;
use xb_core::repository::{Limits, Repository};
use xb_core::restore::{Overwrite, RestoreOptions};
use xb_core::retention::{self, Policy};
use xb_core::rewrite::RewriteOptions;
use xb_core::role::{self, Role};
use xb_core::select::{Excludes, files_from};
use xb_core::snapshots::{self, Filter};
use xb_core::stdin::Input;
#[cfg(feature = "fuse")]
use xb_core::view::View;
use xb_core::{ledger, lock, password, repository, signing, tape};
use xb_format::SecretString;
use xb_format::snapshot::{Compression, LockMode, ObjectLock, Speed, Thaw};
use xc_core::cancel::{self, CancelToken};
use xc_core::envelope::PluginPrompts;

fn main() -> ExitCode {
    if x_term::llm::asked() {
        let code = x_term::llm::print(include_str!("../../../../../docs/llm/xxbackup.md"));
        return if code == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    }
    let matches = match cli::command().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => {
            let code = if error.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
            return if error.print().is_ok() {
                code
            } else {
                ExitCode::FAILURE
            };
        }
    };
    let options = Options::from_arg_matches(&matches).expect("clap validated global arguments");
    let result = run(&matches, &options);
    if options.requests {
        output::requests(options.json);
    }
    match result {
        Ok(code) => code,
        Err(error) => failure(options.json, error.kind().code(), &error.message()),
    }
}

fn failure(json: bool, code: &str, message: &str) -> ExitCode {
    if json {
        eprintln!("{}", serde_json::json!({"error": code, "message": message}));
    } else {
        eprintln!("{}", output::clean(message));
    }
    ExitCode::FAILURE
}

fn parsed<T: FromArgMatches>(args: &ArgMatches) -> T {
    T::from_arg_matches(args).expect("clap validated the arguments")
}

fn run(matches: &ArgMatches, options: &Options) -> Result<ExitCode> {
    // clap checks conflicts per command before propagating global options.
    if options.password_file.is_some() && options.password_command.is_some() {
        return Err(Error::invalid_request(
            "Choose either --password-file or --password-command",
        ));
    }
    let (name, args) = matches.subcommand().expect("a subcommand is required");
    match name {
        "init" => init(&parsed(args), options),
        "backup" => backup(parsed(args), options),
        "snapshots" => list(&parsed(args), options),
        "ls" => browse::ls(&parsed(args), options),
        "find" => browse::find(&parsed(args), options),
        "diff" => browse::diff(&parsed(args), options),
        "dump" => dump(&parsed(args), options),
        "mount" => mount(&parsed(args), options),
        "restore" => restore(parsed(args), options),
        "export" => copy_out(&parsed(args), options),
        "tapes" => tapes(&parsed(args), options),
        "copy" => copy(&parsed(args), options),
        "replicate" => replicate(&parsed(args), options),
        "import-tar" => import_tar(parsed(args), options),
        "check" => check(&parsed(args), options),
        "drill" => drill(parsed(args), options),
        "forget" => forget(&parsed(args), options),
        "prune" => prune(&parsed(args), options),
        "plan" => plan::run(parsed(args), options),
        "rewrite" => rewrite(parsed(args), options),
        "repair" => repair(parsed(args), options),
        "key" => key(&parsed(args), options),
        "serve" => serve(parsed(args)),
        "daemon" => {
            let args: cli::Daemon = parsed(args);
            daemon::run(args.system, &args.command, options)
        }
        "role" => role(&parsed(args), options),
        "stats" => stats(&parsed(args), options),
        "unlock" => unlock(&parsed(args), options),
        "fake-job" => {
            let path = args.get_one::<PathBuf>("PATH").expect("default entry");
            let outcome = *args.get_one::<Outcome>("outcome").expect("default outcome");
            let repo = options.repo.clone().unwrap_or_else(|| "example".into());
            follow(fake::fake_job(repo, path.clone(), outcome)?, options)
        }
        _ => unreachable!("clap knows no other commands"),
    }
}

fn repo(options: &Options) -> Result<PathBuf> {
    options
        .repo
        .clone()
        .or_else(|| std::env::var_os("XXB_REPO").map(PathBuf::from))
        .filter(|repo| !repo.as_os_str().is_empty())
        .ok_or_else(|| Error::invalid_request("Name the repository with --repo or XXB_REPO"))
}

fn access(options: &Options, no_lock: bool) -> Access {
    let given = match (&options.password_file, &options.password_command) {
        (Some(file), _) => Some(password::Source::File(file.clone())),
        (_, Some(command)) => Some(password::Source::Command(command.clone())),
        _ => password::Source::from_environment(|name| std::env::var_os(name)),
    };
    Access {
        password: given,
        identity: options
            .identity
            .clone()
            .or_else(|| std::env::var_os("XXB_IDENTITY_FILE").map(PathBuf::from)),
        prompts: Some(Prompts(Arc::new(Terminal))),
        cache: options.cache_dir.clone(),
        retry_lock: options.retry_lock.unwrap_or_default(),
        no_lock,
        limits: Limits {
            upload: options.limit_upload,
            download: options.limit_download,
        },
    }
}

/// Set while the terminal waits for a password.
static PROMPT: AtomicBool = AtomicBool::new(false);

/// Ask on the terminal. Without one there is no password.
fn prompt(text: &str) -> Option<Secret> {
    PROMPT.store(true, Ordering::Relaxed);
    let typed = rpassword::prompt_password(text);
    PROMPT.store(false, Ordering::Relaxed);
    typed
        .ok()
        .filter(|typed| !typed.is_empty())
        .map(|typed| Secret::new(typed.into_bytes()))
}

fn ask(repo: &Path, attempt: u32) -> Option<Secret> {
    if attempt > 1 {
        eprintln!("This password is wrong.");
    }
    prompt(&format!(
        "Password for {}: ",
        output::clean(&repo.to_string_lossy())
    ))
}

fn open(options: &Options) -> Result<(Access, Repository)> {
    let path = repo(options)?;
    let access = access(options, false);
    let repo = access.open(&path, &mut |attempt| Ok(ask(&path, attempt)))?;
    Ok((access, repo))
}

fn init(args: &cli::Init, options: &Options) -> Result<ExitCode> {
    let path = repo(options)?;
    let password = match args.encryption {
        cli::Encryption::Off => None,
        cli::Encryption::Age => Some(match access(options, false).password {
            Some(source) => source.read()?,
            None => new_password()?,
        }),
    };
    if args.recovery_kit.is_some() && password.is_none() {
        return Err(Error::invalid_request(
            "a repository without encryption has no key for a recovery kit",
        ));
    }
    let lock = args
        .object_lock
        .zip(args.retain)
        .map(|(mode, days)| ObjectLock {
            mode: match mode {
                cli::ObjectLock::Governance => LockMode::Governance,
                cli::ObjectLock::Compliance => LockMode::Compliance,
            },
            days,
        });
    let made = repository::create(&path, args.compression.into(), password.as_ref(), lock)?;
    let config = made.config();
    if options.json {
        output::json(&serde_json::json!({
            "repo": JobPath(path.clone()),
            "repo_id": config.repo_id,
            "encrypted": password.is_some(),
        }))?;
    } else if !options.quiet {
        let shown = output::clean(&path.to_string_lossy());
        println!("Created the repository {} in {shown}", config.repo_id);
        if password.is_some() {
            println!("Keep the password safe. Without it nobody can read the backups.");
        } else {
            println!("It is not encrypted. Anyone who can read it can read the backups.");
        }
    }
    if let Some(file) = &args.recovery_kit {
        export(&made, &path, file, options)?;
    }
    Ok(ExitCode::SUCCESS)
}

impl From<cli::Compression> for Compression {
    fn from(compression: cli::Compression) -> Self {
        match compression {
            cli::Compression::Auto => Self::Auto,
            cli::Compression::Zstd => Self::Zstd,
            cli::Compression::Off => Self::Off,
        }
    }
}

/// What age plugins ask and say.
struct Terminal;

impl PluginPrompts for Terminal {
    fn message(&self, plugin: &str, message: &str) {
        eprintln!("{plugin}: {message}");
    }

    fn confirm(&self, plugin: &str, message: &str, yes: &str, no: Option<&str>) -> Option<bool> {
        let no = no.unwrap_or("cancel");
        let answer = self.text(plugin, &format!("{message} (y: {yes}, n: {no})"))?;
        Some(answer.trim().eq_ignore_ascii_case("y"))
    }

    fn text(&self, plugin: &str, message: &str) -> Option<String> {
        if !io::stdin().is_terminal() {
            return None;
        }
        eprint!("{plugin}: {message}: ");
        let mut line = String::new();
        let read = io::stdin().read_line(&mut line).ok()?;
        (read > 0).then(|| line.trim_end_matches(['\r', '\n']).to_owned())
    }

    fn secret(&self, plugin: &str, message: &str) -> Option<SecretString> {
        let typed = prompt(&format!("{plugin}: {message}: "))?;
        str::from_utf8(typed.expose()).ok().map(SecretString::from)
    }
}

fn new_password() -> Result<Secret> {
    let password = prompt("New password: ").ok_or_else(|| {
        Error::new(
            ErrorKind::PasswordRequired,
            "An encrypted repository needs a password. Use a terminal, --password-file, --password-command or --encryption off",
        )
    })?;
    match prompt("The same again: ") {
        Some(again) if again.expose() == password.expose() => Ok(password),
        _ => Err(Error::invalid_request("The passwords are not the same")),
    }
}

fn job_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<JobPath> {
    paths.into_iter().map(JobPath).collect()
}

fn backup(args: cli::Backup, options: &Options) -> Result<ExitCode> {
    let mut sources = args.paths;
    for (lists, raw) in [(&args.files_from, false), (&args.files_from_raw, true)] {
        for list in lists {
            sources.extend(if list == Path::new("-") {
                files_from(io::stdin().lock(), raw)?
            } else {
                let file = std::fs::File::open(list);
                files_from(file.map_err(|error| Error::io(error, "open", list))?, raw)?
            });
        }
    }
    let input = (args.stdin || args.stdin_from_command).then(|| Input {
        name: args.stdin_filename.into(),
        command: job_paths(std::mem::take(&mut sources)),
    });
    if sources.is_empty() && input.is_none() && args.app.is_empty() {
        return Err(Error::invalid_request("There is nothing to back up"));
    }
    let request = Request::Backup {
        repo: repo(options)?.into(),
        sources: job_paths(sources),
        dry_run: args.dry_run,
        options: Box::new(BackupOptions {
            excludes: Excludes {
                patterns: args.exclude,
                ignore_case: args.iexclude,
                files: job_paths(args.exclude_file),
                presets: args.exclude_preset,
                caches: args.exclude_caches,
                if_present: job_paths(args.exclude_if_present.into_iter().map(PathBuf::from)),
                larger_than: args.exclude_larger_than,
            },
            one_file_system: args.one_file_system,
            numeric_ids: args.numeric_ids,
            read_special: args.read_special,
            host: args.host,
            tags: args.tag,
            time: args.time,
            description: args.description,
            parent: args.parent,
            group_by: Some(args.group_by),
            files_cache: Some(args.files_cache),
            threads: args.threads,
            input,
            apps: args.app,
            fs_snapshot: args.fs_snapshot,
            hooks: Hooks {
                before: args.run_before,
                after: args.run_after,
                on_error: args.run_on_error,
                timeout: Some(args.hook_timeout.as_secs().max(1)),
            },
            standalone: args.standalone,
            sign: signing_file(args.sign),
        }),
    };
    follow(engine::start(request, access(options, false))?, options)
}

fn serve(args: cli::Serve) -> Result<ExitCode> {
    let failed = |error| Error::io(error, "serve", Path::new("the client"));
    if args.id {
        println!("{}", xb_core::computer_id().map_err(failed)?);
        return Ok(ExitCode::SUCCESS);
    }
    if !args.listen && io::stdin().is_terminal() {
        return Err(Error::invalid_request(
            "A client starts this through ssh. Use --repo ssh://USER@HOST/PATH on the other computer, \
             or --listen here",
        ));
    }
    let options = xb_core::ServeOptions {
        append_only: args.append_only,
        read_only: args.read_only,
        restrict: args.restrict_to_path,
        quota: args.quota,
        udp_ports: args.udp_ports,
    };
    if args.listen {
        let listening = xb_core::ListenOptions {
            allow: args.allow,
            port: args.port,
            alone: args.direct,
        };
        xb_core::listen(&listening, &options, |line| eprintln!("{line}")).map_err(failed)?;
        return Ok(ExitCode::SUCCESS);
    }
    // Rust's stdout looks for line ends in everything.
    let served = io::stdout()
        .as_fd()
        .try_clone_to_owned()
        .and_then(|output| xb_core::serve(io::stdin().lock(), File::from(output), &options));
    served.map_err(failed)?;
    Ok(ExitCode::SUCCESS)
}

fn role(args: &cli::Role, options: &Options) -> Result<ExitCode> {
    let cli::RoleCommand::Print {
        role,
        ssh_key,
        object_lock,
    } = &args.command;
    let address = repo(options)?;
    let address = address
        .to_str()
        .ok_or_else(|| Error::invalid_request("The address is not text"))?;
    let key = ssh_key
        .as_ref()
        .map(|file| std::fs::read_to_string(file).map_err(|error| Error::io(error, "read", file)))
        .transpose()?;
    let role = match role {
        cli::RoleName::Backup => Role::Backup,
        cli::RoleName::Maintenance => Role::Maintenance,
        cli::RoleName::Auditor => Role::Auditor,
    };
    println!(
        "{}",
        role::policy(role, address, key.as_deref(), *object_lock)?
    );
    Ok(ExitCode::SUCCESS)
}

fn signing_file(given: Option<PathBuf>) -> Option<JobPath> {
    given
        .or_else(|| std::env::var_os("XXB_SIGNING_KEY").map(PathBuf::from))
        .map(Into::into)
}

fn import_tar(args: cli::ImportTar, options: &Options) -> Result<ExitCode> {
    let request = Request::ImportTar {
        repo: repo(options)?.into(),
        tar: args.file.into(),
        options: Box::new(ImportOptions {
            host: args.host,
            tags: args.tag,
            time: args.time,
            description: args.description,
            sign: signing_file(args.sign),
        }),
    };
    follow(engine::start(request, access(options, false))?, options)
}

fn copy_out(args: &cli::Export, options: &Options) -> Result<ExitCode> {
    let Some(destination) = &args.destination else {
        return to_tape(args, options);
    };
    let request = Request::Export {
        repo: repo(options)?.into(),
        snapshot: args.snapshot.clone(),
        destination: destination.clone().into(),
    };
    into_other(request, destination, &args.other, &args.select, options)
}

fn to_tape(args: &cli::Export, options: &Options) -> Result<ExitCode> {
    let device = args.to_tape.clone().expect("clap asks for one of both");
    let filter = filter(&args.select)?;
    let path = repo(options)?;
    let request = Request::Export {
        repo: path.clone().into(),
        snapshot: args.snapshot.clone(),
        destination: device.clone().into(),
    };
    let drive = tape::Drive::open(tape::Options {
        device,
        label: args.tape.label.clone(),
        overwrite: args.tape.overwrite_tape,
        verify: !args.tape.no_verify,
        catalog: args.tape.catalog.clone().or_else(tape::usual_catalog),
    })?;
    let from_access = access(options, args.other.no_lock);
    let from = from_access.open(&path, &mut |attempt| Ok(ask(&path, attempt)))?;
    let password = match (args.other.encryption, &args.other.dest_password_file) {
        (cli::Encryption::Off, _) => None,
        (cli::Encryption::Age, Some(file)) => Some(password::Source::File(file.clone()).read()?),
        (cli::Encryption::Age, None) => Some(new_password()?),
    };
    let copy = tape::Copy {
        compression: args.other.compression.into(),
        password,
    };
    let (job, written) = engine::start_tape(request, (from_access, from), filter, copy, drive)?;
    let code = follow(job, options)?;
    if let Some(entry) = written.get()
        && !options.json
        && !options.quiet
    {
        println!(
            "Written to the tape as file {}, {}, with the label {}",
            entry.file,
            output::size(entry.bytes),
            entry.label
        );
    }
    Ok(code)
}

fn tapes(args: &cli::Tapes, options: &Options) -> Result<ExitCode> {
    let path = args.catalog.clone().or_else(tape::usual_catalog);
    let path = path.ok_or_else(|| Error::invalid_request("set HOME or give --catalog"))?;
    output::tapes(&tape::catalog(&path)?, options.json)?;
    Ok(ExitCode::SUCCESS)
}

fn copy(args: &cli::Copy, options: &Options) -> Result<ExitCode> {
    let request = Request::Copy {
        repo: repo(options)?.into(),
        destination: args.destination.clone().into(),
        snapshots: args.snapshots.clone(),
    };
    into_other(
        request,
        &args.destination,
        &args.other,
        &args.select,
        options,
    )
}

fn replicate(args: &cli::Replicate, options: &Options) -> Result<ExitCode> {
    let request = Request::Replicate {
        repo: repo(options)?.into(),
        destination: args.destination.clone().into(),
        dry_run: args.dry_run,
        every: args.every.map(|every| every.as_secs()),
    };
    follow(
        engine::start(request, access(options, args.no_lock))?,
        options,
    )
}

/// Copy between repositories. Unlike a job this asks for two passwords, and
/// first.
fn into_other(
    request: Request,
    destination: &Path,
    args: &cli::Other,
    select: &Select,
    options: &Options,
) -> Result<ExitCode> {
    let filter = filter(select)?;
    let path = repo(options)?;
    let from_access = access(options, args.no_lock);
    let from = from_access.open(&path, &mut |attempt| Ok(ask(&path, attempt)))?;
    // Only what is meant for the other repository may open it.
    let to_access = Access {
        password: args.dest_password_file.clone().map(password::Source::File),
        identity: None,
        ..access(options, false)
    };
    let to = if repository::exists(destination)? {
        to_access.open(destination, &mut |attempt| Ok(ask(destination, attempt)))?
    } else {
        let password = match (args.encryption, &to_access.password) {
            (cli::Encryption::Off, _) => None,
            (cli::Encryption::Age, Some(source)) => Some(source.read()?),
            (cli::Encryption::Age, None) => Some(new_password()?),
        };
        repository::create(
            destination,
            args.compression.into(),
            password.as_ref(),
            None,
        )?;
        // Now with the limit for uploads.
        to_access.open(destination, &mut |_| {
            Ok(password
                .as_ref()
                .map(|password| Secret::new(password.expose())))
        })?
    };
    let job = engine::start_copy(request, (from_access, from), (to_access, to), filter)?;
    follow(job, options)
}

fn filter(select: &Select) -> Result<Filter> {
    let time = |text: &Option<String>| -> Result<Option<i64>> {
        let time = text.as_deref().map(snapshots::parse_time).transpose()?;
        Ok(time.map(|time| time.as_second()))
    };
    let paths = select.path.iter().map(|path| {
        // As a backup would name it. The path need not be there any more.
        std::path::absolute(path).unwrap_or_else(|_| path.clone())
    });
    Ok(Filter {
        hosts: select.host.clone(),
        tags: tag_sets(&select.tag),
        paths: job_paths(paths),
        after: time(&select.after)?,
        before: time(&select.before)?,
    })
}

fn tag_sets(sets: &[String]) -> Vec<Vec<String>> {
    sets.iter()
        .map(|set| set.split(',').map(Into::into).collect())
        .collect()
}

/// The snapshots that fit, or of those only the ones that are named.
fn chosen(
    access: &Access,
    repo: &Repository,
    filter: &Filter,
    names: &[String],
) -> Result<Vec<snapshots::Summary>> {
    let mut found = snapshots::list(repo, access.caches(repo).ok().as_ref())?;
    found.retain(|snapshot| filter.matches(snapshot));
    if !names.is_empty() {
        let mut named = Vec::new();
        for name in names {
            named.push(snapshots::resolve(&found, name)?.id.clone());
        }
        found.retain(|snapshot| named.contains(&snapshot.id));
    }
    Ok(found)
}

fn key(args: &cli::Key, options: &Options) -> Result<ExitCode> {
    let new = |file: &Option<PathBuf>| match file {
        Some(file) => password::Source::File(file.clone()).read(),
        None => new_password(),
    };
    let said = |text: String| {
        if !options.quiet {
            println!("{text}");
        }
    };
    match &args.command {
        KeyCommand::Signing { file } => return signing_key(file),
        KeyCommand::List => {
            let (_, repo) = open(options)?;
            output::keys(&keys::list(&repo)?, options.json)?;
        }
        KeyCommand::Add {
            recipient,
            new_password_file,
        } => {
            let (access, repo) = open(options)?;
            let _lease = access.lock_shared(&repo)?;
            if recipient.is_empty() {
                let id = keys::add_password(&repo, &new(new_password_file)?)?;
                said(format!("Added the key {id}"));
            }
            for recipient in recipient {
                let id = keys::add_recipient(&repo, recipient, access.prompts.as_ref())?;
                said(format!("Added the key {id}"));
            }
        }
        KeyCommand::Remove { id } => {
            let (access, repo) = open(options)?;
            let _lease = access.lock_exclusive(&repo)?;
            let id = keys::remove(&repo, id)?;
            said(format!("Removed the key {id}"));
        }
        KeyCommand::Passwd { new_password_file } => {
            let path = repo(options)?;
            let mut access = access(options, false);
            // The old password is needed itself, to find what it opens.
            access.identity = None;
            let (repo, old) = open_with_password(&mut access, &path)?;
            let _lease = access.lock_exclusive(&repo)?;
            let old = old.ok_or_else(|| {
                Error::invalid_request("the repository is not encrypted and has no password")
            })?;
            let id = keys::change_password(&repo, &old, &new(new_password_file)?)?;
            said(format!("Changed the password. The new key is {id}"));
        }
        KeyCommand::Rotate {
            rewrite,
            recipient,
            new_password_file,
            remove_others,
            sign,
        } => {
            let path = repo(options)?;
            let mut access = access(options, false);
            let (repo, old) = open_with_password(&mut access, &path)?;
            let lease = access.lock_exclusive(&repo)?;
            let password = match new_password_file {
                Some(file) => Some(password::Source::File(file.clone()).read()?),
                None if !recipient.is_empty() => None,
                // With an age key, nothing says what its public key is.
                None => Some(old.map_or_else(new_password, Ok)?),
            };
            let mut ways: Vec<Way> = password.map(Way::Password).into_iter().collect();
            ways.extend(recipient.iter().cloned().map(Way::Recipient));
            let (repo, ids) = keys::rotate(&repo, &ways, *remove_others, access.prompts.as_ref())?;
            said(format!(
                "The repository has a new key, which these open: {}\nRecovery kits from before do \
                 not open what comes now, so print a new one: xxbackup key export",
                ids.join(", ")
            ));
            if *rewrite {
                // The job locks it itself.
                drop(lease);
                let sign = sign.clone().map(Into::into);
                let job = engine::start_rekey(path.into(), repo, access, sign)?;
                return follow(job, options);
            }
            said(
                "Whoever has the old key can still read what is stored already, until: xxbackup \
                 key rewrite"
                    .into(),
            );
        }
        KeyCommand::Rewrite { dry_run, sign } => {
            let request = Request::Rekey {
                repo: repo(options)?.into(),
                dry_run: *dry_run,
                sign: sign.clone().map(Into::into),
            };
            return follow(engine::start(request, access(options, false))?, options);
        }
        KeyCommand::Export { file } => {
            let (_, repo) = open(options)?;
            export(&repo, &self::repo(options)?, file, options)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// Also gives the password, if that opened the repository.
fn open_with_password(access: &mut Access, path: &Path) -> Result<(Repository, Option<Secret>)> {
    let mut used = None;
    let source = access.password.take();
    let repo = access.open(path, &mut |attempt| {
        let password = match &source {
            Some(_) if attempt > 1 => None,
            Some(source) => Some(source.read()?),
            None => ask(path, attempt),
        };
        used = password.as_ref().map(|it| Secret::new(it.expose()));
        Ok(password)
    })?;
    Ok((repo, used))
}

/// Write the recovery kit. Its text says what to do with it.
fn export(repo: &Repository, location: &Path, file: &Path, options: &Options) -> Result<()> {
    keys::export(repo, location, file)?;
    if !options.quiet && !options.json {
        println!(
            "Wrote the recovery kit to {}. Print it, keep it safe and delete the file.",
            output::clean(&file.to_string_lossy())
        );
    }
    Ok(())
}

fn signing_key(file: &Path) -> Result<ExitCode> {
    let key = if file.try_exists().unwrap_or(true) {
        signing::read(file)?
    } else {
        signing::create(file)?
    };
    let name = format!("xxbackup key of {}", engine::host_name());
    io::stdout().write_all(key.public_text(&name)?.as_bytes())?;
    Ok(ExitCode::SUCCESS)
}

fn stats(args: &cli::Stats, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    let (access, repo) = open(options)?;
    let found = chosen(&access, &repo, &filter, &args.snapshots)?;
    let live = !options.json && !options.quiet && io::stderr().is_terminal();
    let stats = xb_core::stats::stats(&repo, &found, &|done, total| {
        if live && done == total {
            eprint!("\r\x1b[K");
        } else if live && done % 16 == 1 {
            eprint!("\r\x1b[KReading indexes: {done} of {total}");
        }
    })?;
    output::stats(&stats, args.by, options.json)?;
    Ok(ExitCode::SUCCESS)
}

fn list(args: &cli::Snapshots, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    let (access, repo) = open(options)?;
    let mut found = chosen(&access, &repo, &filter, &args.snapshots)?;
    if let Some(count) = args.latest {
        found = snapshots::latest(found, args.group_by.unwrap_or_default(), count);
    }
    output::snapshots(found, args.group_by, args.compact, options.json)?;
    Ok(ExitCode::SUCCESS)
}

/// Shows warnings, and stops when a signal came.
struct Warnings<'a> {
    token: &'a CancelToken,
    options: &'a Options,
}

impl Reporter for Warnings<'_> {
    fn report(&mut self, event: Event) -> Result<()> {
        if let Event::Warning(warning) = event
            && !self.options.quiet
        {
            eprintln!("{}", output::clean(&warning.message));
        }
        Ok(())
    }

    fn cancelled(&self) -> Result<()> {
        cancel::scope(self.token, cancel::check).map_err(Into::into)
    }
}

/// Standard output has the content, so this is no job with events there.
fn dump(args: &cli::Dump, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    let (access, repo) = open(options)?;
    let token = CancelToken::new();
    let stop = token.clone();
    // In order, so that no lock or temporary file stays.
    let _ = ctrlc::set_handler(move || {
        if stop.is_cancelled() {
            std::process::exit(1);
        }
        stop.cancel();
    });
    let _lease = (!args.no_lock)
        .then(|| access.lock_shared(&repo))
        .transpose()?;
    let mut found = snapshots::list(&repo, access.caches(&repo).ok().as_ref())?;
    found.retain(|snapshot| filter.matches(snapshot));
    let id = snapshots::resolve(&found, &args.snapshot)?.id.parse()?;
    let snapshot = repo
        .snapshot(&id)?
        .ok_or_else(|| Error::no_such_member("the snapshot is gone"))?;
    let archive = args.archive.map(|archive| match archive {
        cli::Archive::Tar => Archive::Tar,
        cli::Archive::TarZst => Archive::TarZst,
        cli::Archive::Zip => Archive::Zip,
        cli::Archive::SevenZip => Archive::SevenZip,
    });
    let mut out = io::BufWriter::with_capacity(256 << 10, io::stdout().lock());
    let mut reporter = Warnings {
        token: &token,
        options,
    };
    cancel::scope(&token, || {
        dump::dump(
            &repo,
            &snapshot,
            &args.place,
            archive,
            &mut out,
            &mut reporter,
        )
    })?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(feature = "fuse")]
fn mount(args: &cli::Mount, options: &Options) -> Result<ExitCode> {
    let filter = filter(&args.select)?;
    if !args.target.is_dir() {
        return Err(Error::invalid_request(format!(
            "{} is not a directory",
            args.target.display()
        )));
    }
    let (access, repo) = open(options)?;
    let lease = (!args.no_lock)
        .then(|| access.lock_shared(&repo))
        .transpose()?;
    let caches = access.caches(&repo).ok();
    let mut found = snapshots::list(&repo, caches.as_ref())?;
    found.retain(|snapshot| filter.matches(snapshot));
    let count = found.len();
    let view = View::new(repo, caches, lease, found)?;
    xb_fuse::mount(view, &args.target, args.allow_other, |mut unmount| {
        let set = ctrlc::set_handler(move || {
            if let Err(error) = unmount() {
                eprintln!("error: cannot unmount: {error}");
            }
        });
        set.map_err(|error| Error::invalid_request(error.to_string()))?;
        if !options.quiet {
            let s = if count == 1 { "" } else { "s" };
            eprintln!(
                "{count} snapshot{s} in {}. Ctrl-C or `umount` ends this",
                args.target.display()
            );
        }
        Ok(())
    })?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(feature = "fuse"))]
fn mount(_: &cli::Mount, _: &Options) -> Result<ExitCode> {
    Err(Error::invalid_request(
        "this xxbackup was built without `mount`",
    ))
}

fn restore(args: cli::Restore, options: &Options) -> Result<ExitCode> {
    let bytes = args.snapshot.as_bytes();
    let (name, path) = match bytes.iter().position(|&byte| byte == b':') {
        Some(at) => (&bytes[..at], Some(OsStr::from_bytes(&bytes[at + 1..]))),
        None => (bytes, None),
    };
    let snapshot = str::from_utf8(name)
        .map_err(|_| Error::invalid_request("This is not a snapshot ID"))?
        .to_owned();
    let request = Request::Restore {
        repo: repo(options)?.into(),
        snapshot,
        target: args.target.into(),
        filter: Box::new(filter(&args.select)?),
        options: Box::new(RestoreOptions {
            only: Vec::new(),
            measure: false,
            path: path.map(|path| JobPath(path.into())),
            include: args.include,
            exclude: args.exclude,
            overwrite: match args.overwrite {
                cli::Overwrite::Never => Overwrite::Never,
                cli::Overwrite::IfChanged => Overwrite::IfChanged,
                cli::Overwrite::IfNewer => Overwrite::IfNewer,
                cli::Overwrite::Always => Overwrite::Always,
            },
            delete: args.delete,
            verify: args.verify,
            numeric_ids: args.numeric_ids,
            threads: args.threads,
            dry_run: args.dry_run,
            repository: None,
            scratch: false,
            thaw: args.thaw.map(|speed| Thaw {
                speed: match speed {
                    cli::Thaw::Bulk => Speed::Bulk,
                    cli::Thaw::Standard => Speed::Standard,
                    cli::Thaw::Expedited => Speed::Expedited,
                },
                days: args.thaw_days,
            }),
            thaw_every: None,
        }),
    };
    let access = access(options, args.no_lock);
    follow(engine::start(request, access)?, options)
}

fn drill(args: cli::Drill, options: &Options) -> Result<ExitCode> {
    let request = Request::Drill {
        repo: repo(options)?.into(),
        snapshot: args.snapshot,
        filter: Box::new(filter(&args.select)?),
        options: Box::new(DrillOptions {
            full: args.full,
            files: args.files,
            bytes: args.size,
            scratch: args.scratch.map(Into::into),
            command: args.command,
            timeout: args.timeout.map(|time| time.as_secs().max(1)),
        }),
    };
    let access = access(options, args.no_lock);
    follow(engine::start(request, access)?, options)
}

fn check(args: &cli::Check, options: &Options) -> Result<ExitCode> {
    let request = Request::Check {
        repo: repo(options)?.into(),
        read_data: args.read_data || args.read_data_subset.is_some(),
        options: CheckOptions {
            subset: args.read_data_subset,
            storage: args.storage,
            signatures: args.signatures.clone().map(Into::into),
        },
    };
    let access = access(options, args.no_lock);
    follow(engine::start(request, access)?, options)
}

fn forget(args: &cli::Forget, options: &Options) -> Result<ExitCode> {
    let keep = &args.keep;
    let policy = Policy {
        last: keep.keep_last,
        hourly: keep.keep_hourly,
        daily: keep.keep_daily,
        weekly: keep.keep_weekly,
        monthly: keep.keep_monthly,
        yearly: keep.keep_yearly,
        within: keep.keep_within.unwrap_or_default(),
        within_hourly: keep.keep_within_hourly.unwrap_or_default(),
        within_daily: keep.keep_within_daily.unwrap_or_default(),
        within_weekly: keep.keep_within_weekly.unwrap_or_default(),
        within_monthly: keep.keep_within_monthly.unwrap_or_default(),
        within_yearly: keep.keep_within_yearly.unwrap_or_default(),
        tags: tag_sets(&keep.keep_tag),
    };
    let filter = filter(&args.select)?;
    if args.unsafe_allow_remove_all && filter == Filter::default() {
        return Err(Error::invalid_request(
            "--unsafe-allow-remove-all needs --host, --tag, --path, --after or --before",
        ));
    }
    let (access, repo) = open(options)?;
    let lease = (!args.dry_run)
        .then(|| access.lock_shared(&repo))
        .transpose()?;
    let mut found = snapshots::list(&repo, access.caches(&repo).ok().as_ref())?;
    found.retain(|snapshot| filter.matches(snapshot));
    let plan = if args.snapshots.is_empty() {
        policy.plan(found, args.group_by, args.unsafe_allow_remove_all)?
    } else {
        let mut named = Vec::new();
        for name in &args.snapshots {
            let snapshot = snapshots::resolve(&found, name)?;
            if !named.contains(snapshot) {
                named.push(snapshot.clone());
            }
        }
        // Without rules nothing gets a reason to stay.
        let one: snapshots::GroupBy = "".parse().expect("this is no group");
        Policy::default().plan(named, one, true)?
    };
    let gone = retention::gone(&plan)?;
    if let Some(lease) = lease {
        ledger::forget(&repo, &gone, lease.timestamp()?)?;
    }
    if options.json || !options.quiet {
        output::forget(&plan, args.dry_run, options.json)?;
    }
    if args.prune {
        let path = self::repo(options)?.into();
        let job = engine::start_prune(path, repo, access, prune_options(&args.pruning))?;
        return follow(job, options);
    }
    Ok(ExitCode::SUCCESS)
}

fn prune_options(args: &cli::Pruning) -> PruneOptions {
    PruneOptions {
        max_unused: args.max_unused,
        grace: args.grace.as_secs(),
    }
}

fn prune(args: &cli::Prune, options: &Options) -> Result<ExitCode> {
    let request = Request::Prune {
        repo: repo(options)?.into(),
        dry_run: args.dry_run,
        options: prune_options(&args.pruning),
    };
    follow(engine::start(request, access(options, false))?, options)
}

fn repair(args: cli::Repair, options: &Options) -> Result<ExitCode> {
    let repo = repo(options)?.into();
    let request = match args.command {
        cli::RepairCommand::Index { dry_run } => Request::RepairIndex { repo, dry_run },
        cli::RepairCommand::Snapshots {
            dry_run,
            read_data,
            forget,
            sign,
        } => Request::RepairSnapshots {
            repo,
            dry_run,
            options: RepairOptions {
                read_data,
                forget,
                sign: sign.map(Into::into),
            },
        },
    };
    follow(engine::start(request, access(options, false))?, options)
}

fn rewrite(args: cli::Rewrite, options: &Options) -> Result<ExitCode> {
    let request = Request::Rewrite {
        repo: repo(options)?.into(),
        filter: Box::new(filter(&args.select)?),
        snapshots: args.snapshots,
        dry_run: args.dry_run,
        options: Box::new(RewriteOptions {
            excludes: Excludes {
                patterns: args.exclude,
                ignore_case: args.iexclude,
                files: job_paths(args.exclude_file),
                larger_than: args.exclude_larger_than,
                ..Excludes::default()
            },
            forget: args.forget,
            sign: args.sign.map(Into::into),
        }),
    };
    follow(engine::start(request, access(options, false))?, options)
}

fn unlock(args: &cli::Unlock, options: &Options) -> Result<ExitCode> {
    // Locks are not secret, so this works without the password.
    let path = repo(options)?;
    let ended = repository::unlock(&path, args.remove_all)?;
    if options.json {
        let ended: Vec<_> = ended
            .iter()
            .map(|holder| {
                serde_json::json!({
                    "host": holder.host,
                    "pid": holder.pid,
                    "exclusive": holder.mode == lock::Mode::Exclusive,
                    "age_seconds": holder.age.as_secs(),
                })
            })
            .collect();
        output::json(&ended)?;
    } else if !options.quiet {
        for holder in &ended {
            println!(
                "Removed the lock of process {} on {}, last seen {} minutes ago",
                holder.pid,
                output::clean(&holder.host),
                holder.age.as_secs() / 60
            );
        }
        if ended.is_empty() {
            println!("There is no lock to remove");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The job that Ctrl-C stops.
static RUNNING: Mutex<Option<JobControl>> = Mutex::new(None);

/// The first signal ends the job in order. The next ends the process, which
/// leaves a lock that the next command on this computer removes.
fn stop_on_signals(job: &JobHandle) {
    *RUNNING.lock().unwrap() = Some(job.control());
    let stopping = AtomicBool::new(false);
    let _ = ctrlc::set_handler(move || {
        if stopping.swap(true, Ordering::Relaxed) || PROMPT.load(Ordering::Relaxed) {
            std::process::exit(1);
        }
        if let Some(job) = &*RUNNING.lock().unwrap() {
            job.cancel();
        }
    });
}

fn follow(job: JobHandle, options: &Options) -> Result<ExitCode> {
    stop_on_signals(&job);
    let mut out = output::Events::new(options);
    while let Some(event) = job.events().recv() {
        if let Err(error) = out.write(&event) {
            job.cancel();
            job.wait();
            return Err(error.into());
        }
        if let Event::Question(question) = event {
            let answer = match &question.kind {
                QuestionKind::Password { repo, attempt } => ask(&repo.0, *attempt)
                    .map_or(Answer::Skip, |password| Answer::Password { password }),
                // Commands decide everything else by their options.
                _ => {
                    job.cancel();
                    continue;
                }
            };
            job.answer(question.id, answer)?;
        }
    }
    let result = job.wait();
    out.end(&result)?;
    io::stdout().flush()?;
    Ok(match result.status {
        Status::Succeeded => ExitCode::SUCCESS,
        Status::Partial => ExitCode::from(3),
        Status::Failed | Status::Cancelled => match result.error {
            Some(error) => failure(options.json, error.code(), &error.message),
            None => failure(options.json, "failed", "Job stopped without a result"),
        },
    })
}
