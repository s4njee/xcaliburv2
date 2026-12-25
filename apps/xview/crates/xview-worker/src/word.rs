//! Convert an Office source to an anonymous PDF file in a disposable sandbox.
use std::{
    error::Error,
    fs::{File, Metadata},
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const PROFILE: &str = include_str!("writer-profile.xcu");
const SCRIPT: &str = r#"
set -eu
umask 077
mkdir -p /work/profile/user
printf '%s' "$1" > /work/profile/user/registrymodifications.xcu
if ! /office/program/soffice -env:UserInstallation=file:///work/profile \
    --headless --norestore --convert-to pdf:writer_pdf_Export --outdir /work "$2" \
    >/work/writer.log 2>&1; then
    cat /work/writer.log >&2
    exit 20
fi
if [ ! -s /work/source.pdf ]; then
    cat /work/writer.log >&2
    exit 21
fi
exec /usr/bin/cat /work/source.pdf
"#;

fn office_install() -> Option<PathBuf> {
    std::env::var_os("XVIEW_OFFICE")
        .map(PathBuf::from)
        .or_else(|| {
            [
                "/usr/lib/libreoffice",
                "/usr/lib64/libreoffice",
                "/opt/libreoffice",
            ]
            .into_iter()
            .map(PathBuf::from)
            .find(|dir| dir.join("program/soffice").is_file())
        })
        .filter(|dir| dir.is_absolute() && dir.join("program/soffice").is_file())
}

pub fn convert(source: &Path, suffix: &str) -> Result<File, Box<dyn Error>> {
    let office = office_install().ok_or("LibreOffice Writer is required to preview Word files")?;
    let (mut input, _) = super::open_regular(source, xview_core::MAX_INPUT)?;
    verify_container(&mut input, suffix)?;
    input.rewind()?;
    let before = revision(&input.metadata()?);
    let input_name = format!("/input/source.{suffix}");
    let mut pdf = tempfile::tempfile()?;
    let mut diagnostics = tempfile::tempfile()?;
    let result = Command::new("bwrap")
        .args([
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
            "--ro-bind",
            "/usr",
            "/usr",
            "--symlink",
            "usr/bin",
            "/bin",
            "--symlink",
            "usr/lib",
            "/lib",
            "--symlink",
            "usr/lib64",
            "/lib64",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--size",
            "268435456",
            "--tmpfs",
            "/tmp",
            "--size",
            "268435456",
            "--tmpfs",
            "/work",
            "--ro-bind-try",
            "/etc/fonts",
            "/etc/fonts",
            // Debian and Ubuntu keep Writer's own defaults here, and it can't start without them.
            "--ro-bind-try",
            "/etc/libreoffice",
            "/etc/libreoffice",
            "--ro-bind",
        ])
        .arg(office)
        .args([
            "/office",
            "--ro-bind-data",
            "0",
            &input_name,
            "--chdir",
            "/work",
            "--setenv",
            "HOME",
            "/work",
            "--setenv",
            "PATH",
            "/usr/bin",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--setenv",
            "SAL_DISABLE_OPENCL",
            "1",
            "--setenv",
            "SAL_USE_VCLPLUGIN",
            "svp",
            "/bin/sh",
            "-c",
            SCRIPT,
            "xview-writer",
            PROFILE,
            &input_name,
        ])
        .stdin(Stdio::from(input))
        .stdout(Stdio::from(pdf.try_clone()?))
        .stderr(Stdio::from(diagnostics.try_clone()?))
        .status()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "Bubblewrap is required to isolate Word conversion".to_owned()
            } else {
                format!("Could not start Word conversion: {error}")
            }
        })?;
    if !result.success() {
        return match result.code() {
            Some(20 | 21) => {
                diagnostics.rewind()?;
                let mut bytes = Vec::new();
                diagnostics.take(4096).read_to_end(&mut bytes)?;
                let text = String::from_utf8_lossy(&bytes).to_lowercase();
                if text.contains("password") || text.contains("encrypt") {
                    Err("This Word file is password protected. Open it in a document editor.".into())
                } else {
                    Err("Writer could not preview this Word file. It may be protected or damaged.".into())
                }
            }
            _ => Err("Could not run Writer in its sandbox. Check that Bubblewrap and user namespaces work.".into()),
        };
    }
    if before != revision(&std::fs::metadata(source)?) {
        return Err(
            "The source changed during conversion. Open the updated file and try again.".into(),
        );
    }
    let size = pdf.metadata()?.len();
    if size == 0 || size > 128 << 20 {
        return Err("The converted preview exceeded its size limit".into());
    }
    pdf.rewind()?;
    let mut header = [0; 5];
    pdf.read_exact(&mut header)?;
    if &header != b"%PDF-" {
        return Err("Writer returned invalid PDF output".into());
    }
    pdf.rewind()?;
    Ok(pdf)
}

fn verify_container(input: &mut File, suffix: &str) -> Result<(), Box<dyn Error>> {
    const CFB: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
    let mut magic = [0; 8];
    input
        .read_exact(&mut magic)
        .map_err(|_| "This Word file is incomplete")?;
    input.rewind()?;
    if magic == CFB {
        let archive = cfb::CompoundFile::open(input).map_err(|_| "Damaged Word container")?;
        if archive.is_stream("EncryptionInfo") && archive.is_stream("EncryptedPackage") {
            return Err(
                "This Word file is password protected. Open it in a document editor.".into(),
            );
        }
        if suffix == "doc" && archive.is_stream("WordDocument") {
            return Ok(());
        }
    } else if suffix == "docx" && magic.starts_with(b"PK\x03\x04") {
        let archive = zip::ZipArchive::new(input).map_err(|_| "Damaged Word container")?;
        if archive.len() > 20_000 {
            return Err("This Word file has too many package entries".into());
        }
        if archive.index_for_name("[Content_Types].xml").is_some()
            && archive.index_for_name("word/document.xml").is_some()
        {
            return Ok(());
        }
    }
    Err("The file does not contain a supported Word document".into())
}

fn revision(meta: &Metadata) -> [u64; 7] {
    [
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}
