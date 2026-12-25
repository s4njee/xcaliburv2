//! `xc rekey` (PQ6): change who can open archives that are inside age.

use crate::age_args::{self, Open, To};
use crate::backup::{checksum_file, checksum_path, manifest_path, sha256};
use crate::diagnostics::{Diagnostic, Result};
use crate::keys::Keys;
use crate::passwd;
use crate::progress::{self, Job, Kind, Mode};
use crate::rewrite::Bundle;
use crate::signing::Sidecars;
use std::fs;
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use xc_core::Error;
use xc_core::archive::Format;
use xc_core::envelope::{self, Change, Identity, IdentityScope, Recipient, Rekeyed, Seal};
use xc_core::manifest;

#[derive(clap::Args)]
pub(crate) struct Options {
    /// Archives to change, or directories with --recursive.
    #[arg(required = true, value_name = "ARCHIVE")]
    archives: Vec<PathBuf>,
    /// Let the recipients given with -r and -R open the archive too, and keep the others.
    #[arg(long)]
    add: bool,
    /// Take away the key NAME, or the one in FILE. An age header does not say whose it is, so this
    /// needs the private key. Without it, give everyone who may stay with -r.
    #[arg(long, value_name = "NAME|FILE")]
    remove: Vec<PathBuf>,
    /// Encrypt the contents again under a new key. This is the default when an archive changes from
    /// X25519 to post-quantum recipients.
    #[arg(long, conflicts_with_all = ["header_only", "add", "remove"])]
    fresh_key: bool,
    /// Change only the header, which is fast. Someone who knew the contents' key still does.
    #[arg(long)]
    header_only: bool,
    /// Change every archive under a directory whose name ends as .tar.zst.age or .zip.age does.
    #[arg(long)]
    recursive: bool,
    /// Go on with the next archive after a failure.
    #[arg(long)]
    keep_going: bool,
}

/// What is beside an archive inside age, and changes with it.
pub(crate) struct Beside {
    path: PathBuf,
    checksum: Option<PathBuf>,
    manifest: Option<(PathBuf, Vec<manifest::Algorithm>)>,
    targets: Bundle,
}

impl Beside {
    /// From here on, nobody else may change the archive at `path` or the files beside it.
    pub(crate) fn new(path: &Path) -> Result<Self> {
        if xc_core::browse::volumes::Volumes::find(path)?.is_some() {
            return Err(Error::unsupported_format(
                "a split archive cannot be changed; join its volumes first",
            )
            .into());
        }
        let there = |path: &PathBuf| fs::symlink_metadata(path).is_ok();
        let checksum = Some(checksum_path(path)).filter(there);
        let manifest = Some(manifest_path(path)).filter(there);
        let signatures = Sidecars::new(&manifest_path(path));
        if let Some(signature) = [signatures.hybrid, signatures.minisign]
            .iter()
            .find(|path| there(path))
        {
            return Err(Diagnostic::with_hint(
                Error::invalid_request(format!(
                    "{} signs the archive as it is now",
                    shown(signature)
                )),
                "Remove the .sig and .minisig files, change the archive, and sign it again with xc sign.",
            ));
        }
        let sides = manifest.as_deref().into_iter().chain(checksum.as_deref());
        let targets = Bundle::new(path, sides, true)?;
        let manifest = manifest
            .map(|path| described(&path).map(|algorithms| (path, algorithms)))
            .transpose()?;
        Ok(Self {
            path: path.to_owned(),
            checksum,
            manifest,
            targets,
        })
    }

    /// Put `file` in the archive's place, with new files beside it.
    pub(crate) fn publish(
        self,
        file: NamedTempFile,
        check: impl FnOnce() -> xc_core::Result<()>,
    ) -> Result<()> {
        file.as_file().sync_all()?;
        let mut sides = Vec::new();
        if let Some((path, algorithms)) = &self.manifest {
            let header = manifest::describe_sealed(&file.reopen()?, algorithms)?;
            let mut beside = xc_core::stage_output(path, None)?;
            manifest::write_header(beside.as_file_mut(), &header)?;
            beside
                .as_file()
                .set_permissions(fs::metadata(path)?.permissions())?;
            beside.as_file().sync_all()?;
            sides.push(beside);
        }
        if self.checksum.is_some() {
            let digest = sha256(&mut file.reopen()?)?;
            sides.push(checksum_file(
                &self.path,
                &digest,
                Some(&file.as_file().metadata()?),
            )?);
        }
        Ok(self.targets.publish(file, sides, check)?)
    }
}

/// What every archive is changed to.
enum Plan {
    To(Seal),
    Edit {
        add: Vec<Recipient>,
        remove: Vec<Vec<Identity>>,
    },
}

pub(crate) fn run(
    options: &Options,
    to: &To,
    new: crate::NewPassphrase,
    password: &passwd::Input,
    open: &Open,
    mode: Mode,
) -> Result<()> {
    let edit = options.add || !options.remove.is_empty();
    if options.add && !to.given() {
        return Err(Error::invalid_request("--add needs a recipient; give -r or -R").into());
    }
    if edit && !options.add && to.given() {
        return Err(Diagnostic::with_hint(
            Error::invalid_request("--remove keeps the other recipients, and -r replaces them"),
            "Use --add with -r to do both, or leave out --remove.",
        ));
    }
    if edit && new.new_password_file.is_some() {
        return Err(
            Error::invalid_request("a passphrase can't share an archive with recipients").into(),
        );
    }
    let archives = find(options)?;
    let plan = if edit {
        let mut remove = Vec::new();
        for name in &options.remove {
            let mut keys = Keys::new(None, age_args::terminal());
            keys.named(name)?;
            remove.push(keys.finish());
        }
        Plan::Edit {
            add: to.recipients()?,
            remove,
        }
    } else {
        let new_password = passwd::Input::from_file(new.new_password_file);
        let first = &archives[0];
        let sources = std::slice::from_ref(first);
        Plan::To(to.sealing(&new_password, new.weak.weak_ok, first, sources)?)
    };

    let mut scope: Option<IdentityScope> = None;
    let mut failed = 0;
    for archive in &archives {
        let result = one(archive, options, &plan, &mut scope, password, open, mode);
        let Err(mut error) = result else {
            continue;
        };
        error.error = error.error.context(shown(archive));
        if !options.keep_going || archives.len() == 1 || error.error.is_cancelled() {
            return Err(error);
        }
        error.report();
        failed += 1;
    }
    if failed > 0 {
        let message = format!("{failed} of {} archives were not changed", archives.len());
        return Err(Error::from(io::Error::other(message)).into());
    }
    Ok(())
}

fn one(
    archive: &Path,
    options: &Options,
    plan: &Plan,
    scope: &mut Option<IdentityScope>,
    password: &passwd::Input,
    open: &Open,
    mode: Mode,
) -> Result<()> {
    let path = xc_core::canonical_output(archive)?
        .ok_or_else(|| Error::invalid_request("rekey needs a named archive"))?;
    let Some(header) = age_args::header(&path)? else {
        fs::metadata(&path)?;
        return Err(Error::invalid_request("the archive is not encrypted with age").into());
    };
    let beside = Beside::new(&path)?;

    // The keys for the archive before are asked for once.
    let opens = scope.is_some() && envelope::check_identities(fs::File::open(&path)?).is_ok();
    if !opens {
        // One scope ends before the next begins, so that each restores what was there before it.
        *scope = None;
        *scope = open.install(password, &path, true)?;
    }

    let Rekeyed {
        file, after, again, ..
    } = match plan {
        Plan::Edit { add, remove } => envelope::rewrap(&path, &Change::Edit { add, remove })?,
        Plan::To(seal) => {
            let fresh = options.fresh_key
                || !options.header_only && !header.post_quantum() && seal.post_quantum();
            if fresh {
                let display = progress::terminal(
                    mode,
                    Job {
                        doing: "Encrypting",
                        done: "Encrypted",
                        target: shown(archive),
                        context: None,
                        kind: Kind::Archive,
                    },
                );
                display.progress().start(Some(fs::metadata(&path)?.len()));
                let rekeyed = envelope::reseal(&path, seal, display.progress())?;
                display.clear_live_rows();
                rekeyed
            } else {
                envelope::rewrap(&path, &Change::To(seal))?
            }
        }
    };
    beside.publish(file, || Ok(()))?;

    let mut out = crate::stdout::stdout();
    let who = after.describe();
    if again {
        writeln!(
            out,
            "{}: encrypted again under a new key, to {who}",
            shown(archive)
        )?;
    } else {
        writeln!(out, "{}: changed only the header, to {who}", shown(archive))?;
        if !header.post_quantum() && after.post_quantum() {
            crate::warnings::note(
                crate::warnings::Kind::WeakEncryption,
                "the contents keep the key that the X25519 header held; whoever breaks an earlier \
                 copy opens this one too. --fresh-key encrypts them again",
            );
        }
    }
    out.flush()?;
    Ok(())
}

/// The digests in the manifest beside an archive, which has to describe the encrypted file.
fn described(path: &Path) -> Result<Vec<manifest::Algorithm>> {
    let reader = manifest::Reader::new(BufReader::new(fs::File::open(path)?))
        .map_err(|error| error.context(format!("reading {}", shown(path))))?;
    if reader.header().format != manifest::SEALED_FORMAT {
        return Err(Error::invalid_request(format!(
            "{} does not describe the encrypted archive",
            shown(path)
        ))
        .into());
    }
    Ok(reader.header().algorithms.clone())
}

/// The archives to change, with those in directories.
fn find(options: &Options) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for path in &options.archives {
        if !path.is_dir() {
            found.push(path.clone());
        } else if options.recursive {
            walk(path, &mut found)
                .map_err(|error| Error::from(error).context(format!("reading {}", shown(path))))?;
        } else {
            return Err(Diagnostic::with_hint(
                Error::invalid_request(format!("{} is a directory", shown(path))),
                "Add --recursive to change every archive under it.",
            ));
        }
    }
    if found.is_empty() {
        return Err(Error::invalid_request("no archives inside age were found").into());
    }
    Ok(found)
}

/// Other age files, such as keys, are not xc's to change, so only an archive's name counts.
fn walk(directory: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    xc_core::check_interrupt()?;
    let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            walk(&path, found)?;
        } else if kind.is_file()
            && age_args::inner_name(&path)
                .and_then(|inner| Format::from_path(&inner))
                .is_some()
        {
            found.push(path);
        }
    }
    Ok(())
}

fn shown(path: &Path) -> String {
    crate::listing::safe(&path.to_string_lossy())
}
