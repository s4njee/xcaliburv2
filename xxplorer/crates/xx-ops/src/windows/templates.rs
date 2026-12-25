//! WIN-O11. System and personal template discovery and checked no-replace creation.

use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use xx_core::windows_path::validate_new_name;
use xx_winapi::{
    file_identity::{FileId, Stamp, valid_component},
    shell_new::{
        ShellSeed, ShellTemplates, TemplateFolders, is_local_template_path, shell_templates,
        template_folders,
    },
};

use super::{
    Dir, PinnedDir,
    copy::{CopyError, MetadataDifference},
    invalid_name,
};

const TEMPLATE_ITEM: &str = "item";
const MAX_PERSONAL: usize = 2048;
const MAX_CLAIMS: u32 = 1000;
static STAGE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
type TemplateSource = (Dir, OsString, Stamp);
type Publication = (OsString, Vec<MetadataDifference>, Option<io::Error>);

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TemplateOrigin {
    Windows,
    TemplatesFolder,
    BuiltIn,
}

#[derive(Clone, Debug)]
enum Seed {
    Empty,
    Data(Vec<u8>),
    Registered(PathBuf, Vec<PathBuf>),
    Personal {
        parent: PinnedDir,
        name: OsString,
        expected: Stamp,
    },
    Explorer,
}

#[derive(Clone, Debug)]
pub struct NewTemplate {
    label: String,
    origin: TemplateOrigin,
    suggested_name: OsString,
    seed: Seed,
}

impl NewTemplate {
    pub fn label(&self) -> &str {
        &self.label
    }
    pub fn origin(&self) -> TemplateOrigin {
        self.origin
    }
    pub fn suggested_name(&self) -> &OsStr {
        &self.suggested_name
    }
    pub fn requires_explorer(&self) -> bool {
        matches!(self.seed, Seed::Explorer)
    }
}

#[derive(Debug, Default)]
pub struct TemplateCatalog {
    pub entries: Vec<NewTemplate>,
    /// An unreadable provider or discovery limit did not suppress other usable entries.
    pub incomplete: bool,
}

pub fn discover_templates() -> TemplateCatalog {
    let folders = template_folders();
    let mut catalog = TemplateCatalog::default();
    match shell_templates() {
        Ok(system) => catalog.add_windows(system, &folders),
        Err(_) => catalog.incomplete = true,
    }
    catalog.ensure_text_file();
    if let Some(folder) = folders.personal
        && let Err(error) = catalog.add_personal(&folder)
        && error.kind() != io::ErrorKind::NotFound
    {
        catalog.incomplete = true;
    }
    catalog
}

impl TemplateCatalog {
    fn ensure_text_file(&mut self) {
        if !self.entries.iter().any(|entry| {
            !entry.requires_explorer()
                && Path::new(entry.suggested_name())
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(OsStr::new("txt")))
        }) {
            self.entries.insert(
                0,
                NewTemplate {
                    label: "Empty text file (.txt)".into(),
                    origin: TemplateOrigin::BuiltIn,
                    suggested_name: "New Text Document.txt".into(),
                    seed: Seed::Empty,
                },
            );
        }
    }

    fn add_windows(&mut self, mut system: ShellTemplates, folders: &TemplateFolders) {
        self.incomplete |= system.incomplete;
        let search: Vec<_> = [
            &folders.personal,
            &folders.common,
            &folders.windows_shell_new,
        ]
        .into_iter()
        .filter_map(Option::as_ref)
        .cloned()
        .collect();
        system
            .entries
            .sort_by_cached_key(|item| (item.label.to_lowercase(), item.extension.clone()));
        for item in system.entries {
            let mut suggested_name = OsString::from(format!("New {}", item.label));
            suggested_name.push(&item.extension);
            if validate_new_name(&suggested_name).is_err() || suggested_name.len() > 220 {
                suggested_name = OsString::from("New file");
                suggested_name.push(&item.extension);
            }
            self.entries.push(NewTemplate {
                label: format!("{} ({})", item.label, item.extension.to_string_lossy()),
                origin: TemplateOrigin::Windows,
                suggested_name,
                seed: match item.seed {
                    ShellSeed::Empty => Seed::Empty,
                    ShellSeed::Data(data) => Seed::Data(data),
                    ShellSeed::FileName(path) => Seed::Registered(path, search.clone()),
                    ShellSeed::Explorer => Seed::Explorer,
                },
            });
        }
    }

    fn add_personal(&mut self, folder: &Path) -> io::Result<()> {
        require_local(folder)?;
        let parent = Dir::open_absolute(folder)?;
        let pin = parent.pin()?;
        let listing = parent.0.metadata_listing()?;
        let mut entries = listing.attribute_children(MAX_PERSONAL)?;
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        for item in entries {
            if item.directory
                || item.opaque
                || item.name.eq_ignore_ascii_case(OsStr::new("desktop.ini"))
                || validate_new_name(&item.name).is_err()
            {
                continue;
            }
            let expected = match parent
                .open_entry(&item.name)
                .and_then(|entry| entry.stamp())
            {
                Ok(stamp) => stamp,
                Err(_) => {
                    self.incomplete = true;
                    continue;
                }
            };
            const HIDDEN_OR_SYSTEM: u32 = 0x02 | 0x04;
            if expected.directory
                || expected.attributes & HIDDEN_OR_SYSTEM != 0
                || !matches!(expected.file_id, FileId::Full { id, .. } if id == item.id)
            {
                continue;
            }
            self.entries.push(NewTemplate {
                label: item.name.to_string_lossy().into_owned(),
                suggested_name: item.name.clone(),
                origin: TemplateOrigin::TemplatesFolder,
                seed: Seed::Personal {
                    parent: pin.clone(),
                    name: item.name,
                    expected,
                },
            });
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct CreatedTemplate {
    pub name: OsString,
    pub metadata_differences: Vec<MetadataDifference>,
    /// The file is already published. Do not repeat creation on these diagnostics.
    pub metadata_error: Option<io::Error>,
    pub cleanup_error: Option<io::Error>,
}

impl Dir {
    /// Stage once, then claim the first available name with no-replace publication.
    pub fn create_from_template(
        &self,
        template: &NewTemplate,
    ) -> Result<CreatedTemplate, CopyError> {
        self.create_from_template_as(template, &template.suggested_name)
    }

    /// [`create_from_template`](Self::create_from_template) with a name of the user's.
    pub fn create_from_template_as(
        &self,
        template: &NewTemplate,
        preferred: &OsStr,
    ) -> Result<CreatedTemplate, CopyError> {
        validate_new_name(preferred).map_err(invalid_name)?;
        let source = seed_source(&template.seed)?;
        let (stage_name, stage) = self.new_template_stage()?;
        let item = OsStr::new(TEMPLATE_ITEM);
        let result = match source {
            Some((parent, name, expected)) => {
                self.copy_template(&stage, item, &parent, &name, expected, preferred)
            }
            None => self
                .write_inline_template(&stage, item, template, preferred)
                .map(|name| (name, Vec::new(), None))
                .map_err(CopyError::from),
        };
        let cleanup_error = stage
            .stamp()
            .and_then(|stamp| self.0.remove_empty_stage(&stage_name, stamp))
            .err();
        let (name, metadata_differences, metadata_error) = result?;
        Ok(CreatedTemplate {
            name,
            metadata_differences,
            metadata_error,
            cleanup_error,
        })
    }

    fn new_template_stage(&self) -> io::Result<(String, Dir)> {
        for _ in 0..128 {
            let sequence = STAGE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let name = format!(".xxpart-new-{}-{sequence}", std::process::id());
            match self.create_stage(&name) {
                Ok(stage) => return Ok((name, stage)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "No available Windows template stage",
        ))
    }

    fn copy_template(
        &self,
        stage: &Dir,
        item: &OsStr,
        parent: &Dir,
        name: &OsStr,
        expected: Stamp,
        preferred: &OsStr,
    ) -> Result<Publication, CopyError> {
        let copy = stage.copy_regular_from(parent, name, expected, item, |_| Ok(()))?;
        let result = next_name(preferred, |name| {
            self.publish_regular_copy(stage, item, &copy, name)
        })
        .map(|(name, out)| (name, out.differences, out.metadata_error));
        if result.is_err() {
            let _ = stage.0.delete_confirmed(
                item,
                copy.file.stamp(),
                super::delete::ReadOnlyPolicy::DeleteConfirmed,
                |_, _| Ok(()),
            );
        }
        result.map_err(CopyError::from)
    }

    fn write_inline_template(
        &self,
        stage: &Dir,
        item: &OsStr,
        template: &NewTemplate,
        preferred: &OsStr,
    ) -> io::Result<OsString> {
        let mut writer = stage.0.create_staged_file(item)?;
        if let Seed::Data(bytes) = &template.seed {
            writer.write_all(bytes)?;
        }
        let stamp = writer.finish()?.stamp();
        let result = next_name(preferred, |name| {
            self.publish_from(stage, item, stamp, name)
        });
        if result.is_err() {
            let _ = stage.0.delete_confirmed(
                item,
                stamp,
                super::delete::ReadOnlyPolicy::Keep,
                |_, _| Ok(()),
            );
        }
        result.map(|(name, ())| name)
    }
}

fn seed_source(seed: &Seed) -> io::Result<Option<TemplateSource>> {
    match seed {
        Seed::Empty | Seed::Data(_) => Ok(None),
        Seed::Explorer => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "This template requires Windows Explorer",
        )),
        Seed::Personal {
            parent,
            name,
            expected,
        } => {
            let source = parent.open()?;
            expected
                .require_unchanged(source.open_entry(name)?.stamp()?)
                .map_err(io::Error::other)?;
            Ok(Some((source, name.clone(), *expected)))
        }
        Seed::Registered(path, _) if path.is_absolute() => resolve_file(path).map(Some),
        Seed::Registered(path, search) => {
            if !valid_component(path.as_os_str()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid ShellNew template basename",
                ));
            }
            for folder in search {
                if !is_local_template_path(folder) {
                    continue;
                }
                match resolve_file(&folder.join(path)) {
                    Ok(source) => return Ok(Some(source)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                "ShellNew template file not found",
            ))
        }
    }
}

fn resolve_file(path: &Path) -> io::Result<TemplateSource> {
    require_local(path)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Expected a Windows template file",
        ));
    };
    let parent = Dir::open_absolute(parent)?;
    let stamp = parent.open_entry(name)?.stamp()?;
    if stamp.directory {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    Ok((parent, name.to_os_string(), stamp))
}

fn require_local(path: &Path) -> io::Result<()> {
    if is_local_template_path(path) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows template files must be on a local drive",
        ))
    }
}

fn next_name<T>(
    preferred: &OsStr,
    mut claim: impl FnMut(&OsStr) -> io::Result<T>,
) -> io::Result<(OsString, T)> {
    let path = Path::new(preferred);
    for count in 1..=MAX_CLAIMS {
        let name = if count == 1 {
            preferred.to_os_string()
        } else {
            let mut stem = path.file_stem().unwrap_or(preferred).to_os_string();
            stem.push(format!(" ({count})"));
            if let Some(ext) = path.extension() {
                stem.push(".");
                stem.push(ext);
            }
            validate_new_name(&stem).map_err(invalid_name)?;
            stem
        };
        match claim(&name) {
            Ok(choice) => return Ok((name, choice)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "No available Windows template name",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn seed(name: &str, seed: Seed) -> NewTemplate {
        NewTemplate {
            label: name.into(),
            origin: TemplateOrigin::Windows,
            suggested_name: name.into(),
            seed,
        }
    }

    #[test]
    fn creates_text_even_when_windows_only_registers_an_association()
    -> Result<(), Box<dyn std::error::Error>> {
        let catalog = discover_templates();
        let installed: Vec<_> = catalog
            .entries
            .iter()
            .filter(|template| template.origin() == TemplateOrigin::Windows)
            .map(NewTemplate::label)
            .collect();
        println!("WIN-O11 installed ShellNew labels: {installed:?}");
        let text = catalog
            .entries
            .iter()
            .find(|template| {
                !template.requires_explorer()
                    && Path::new(template.suggested_name())
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case(OsStr::new("txt")))
            })
            .expect("Windows recipe or explicit built-in text file");
        assert_ne!(text.origin(), TemplateOrigin::TemplatesFolder);
        let temp = tempfile::tempdir()?;
        let root = Dir::open_absolute(temp.path())?;
        let actual = root.create_from_template(text)?;
        assert!(temp.path().join(&actual.name).is_file());
        if text.origin() == TemplateOrigin::BuiltIn {
            assert_eq!(fs::read(temp.path().join(&actual.name))?, b"");
        }
        assert!(actual.cleanup_error.is_none(), "{:?}", actual.cleanup_error);
        println!(
            "WIN-O11 text creation used {:?}: {}",
            text.origin(),
            text.label()
        );
        if let Some((template, data)) = catalog.entries.iter().find_map(|entry| {
            let is_zip = Path::new(entry.suggested_name()).extension() == Some(OsStr::new("zip"));
            if is_zip && let Seed::Data(data) = &entry.seed {
                Some((entry, data))
            } else {
                None
            }
        }) {
            let created = root.create_from_template(template)?;
            assert_eq!(fs::read(temp.path().join(created.name))?, *data);
            assert!(
                created.cleanup_error.is_none(),
                "{:?}",
                created.cleanup_error
            );
            println!("WIN-O11 created the Windows ZIP recipe byte for byte");
        }
        Ok(())
    }

    #[test]
    fn preserves_binary_data_and_claims_a_new_name_without_clobbering()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let root = Dir::open_absolute(temp.path())?;
        fs::write(temp.path().join("New document.bin"), b"original")?;
        let recipe = seed("New document.bin", Seed::Data(b"\x00\xffabc".to_vec()));
        let made = root.create_from_template(&recipe)?;
        assert_eq!(made.name, "New document (2).bin");
        assert_eq!(fs::read(temp.path().join(&made.name))?, b"\x00\xffabc");
        assert_eq!(fs::read(temp.path().join("New document.bin"))?, b"original");
        assert!(made.cleanup_error.is_none(), "{:?}", made.cleanup_error);
        Ok(())
    }

    #[test]
    fn copies_personal_and_registered_files_keeps_motw_and_rejects_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("Templates");
        let dest = temp.path().join("Destination");
        fs::create_dir(&source)?;
        fs::create_dir(&dest)?;
        fs::write(source.join("sample.txt"), b"template bytes")?;
        fs::write(
            source.join("sample.txt:Zone.Identifier"),
            b"[ZoneTransfer]\r\nZoneId=3\r\n",
        )?;
        let mut catalog = TemplateCatalog::default();
        catalog.add_personal(&source)?;
        let personal = &catalog.entries[0];
        assert_eq!(personal.origin(), TemplateOrigin::TemplatesFolder);
        let root = Dir::open_absolute(&dest)?;
        let registered = seed(
            "sample.txt",
            Seed::Registered("sample.txt".into(), vec![source.clone()]),
        );
        let first = root.create_from_template(&registered)?;
        let second = root.create_from_template(personal)?;
        assert_eq!(first.name, "sample.txt");
        assert_eq!(second.name, "sample (2).txt");
        for name in [&first.name, &second.name] {
            assert_eq!(fs::read(dest.join(name))?, b"template bytes");
            let mut ads = name.clone();
            ads.push(":Zone.Identifier");
            assert_eq!(fs::read(dest.join(ads))?, b"[ZoneTransfer]\r\nZoneId=3\r\n");
        }
        assert!(first.metadata_error.is_none() && second.metadata_error.is_none());
        fs::write(source.join("sample.txt"), b"changed behind catalog")?;
        assert!(root.create_from_template(personal).is_err());
        assert_eq!(fs::read_dir(dest)?.count(), 2);
        Ok(())
    }

    #[test]
    fn refuses_command_only_remote_and_traversing_recipes_before_creating_a_stage() -> io::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let root = Dir::open_absolute(temp.path())?;
        for recipe in [
            seed("external.txt", Seed::Explorer),
            seed(
                "remote.txt",
                Seed::Registered(r"\\invalid.example\share\template".into(), vec![]),
            ),
            seed(
                "up.txt",
                Seed::Registered(r"..\outside".into(), vec![temp.path().into()]),
            ),
        ] {
            assert!(root.create_from_template(&recipe).is_err());
        }
        assert_eq!(fs::read_dir(temp.path())?.count(), 0);
        Ok(())
    }
}
