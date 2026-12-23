//! Verified, compressed input segments that can be made before any worker starts encoding.

use super::*;

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct SegmentStamp {
    bytes: u64,
    xxh3: String,
}

fn identity(plan: &Plan, version: &str) -> Result<String> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    let bytes = plan.source.as_os_str().as_bytes();
    hash.update(&bytes.len().to_le_bytes());
    hash.update(bytes);
    let stream = plan.probe.video.as_ref().context("no input video")?.index;
    hash.update(format!("av1-inputs-v1 {version} {stream} {:?}\n", plan.stamp).as_bytes());
    hash.update(&serde_json::to_vec(&plan.layout)?);
    Ok(format!("{:032x}", hash.digest128()))
}

pub(super) fn root(output: &Path) -> PathBuf {
    guard::work_dir(output).join("av1-inputs")
}

pub(super) fn location(plan: &Plan, version: &str, output: &Path) -> Result<PathBuf> {
    Ok(root(output).join(identity(plan, version)?))
}

fn stamps(plan: &Plan, dir: &Path, cancel: &CancelToken) -> Result<Vec<SegmentStamp>> {
    plan.layout
        .segments
        .iter()
        .map(|s| {
            ensure!(!cancel.is_cancelled(), "cancelled");
            let path = dir.join(s.file_name());
            ensure!(path.symlink_metadata()?.is_file(), "not a prepared segment: {}", path.display());
            let (bytes, xxh3) = xdis_zip::hash_file(&path)?;
            Ok(SegmentStamp { bytes, xxh3 })
        })
        .collect()
}

pub(super) fn verify(plan: &Plan, dir: &Path, cancel: &CancelToken) -> Result<()> {
    let expected: Vec<SegmentStamp> = serde_json::from_reader(File::open(dir.join("segments.json"))?)?;
    ensure!(
        expected == stamps(plan, dir, cancel)?,
        "prepared source segments failed their checksum: {}",
        dir.display()
    );
    ensure!(media::stamp(&plan.source)? == plan.stamp, "source changed during preparation");
    Ok(())
}

pub(super) fn prepare(
    plan: &Plan,
    opts: &Options,
    version: &str,
    output: &Path,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    let dir = location(plan, version, output)?;
    if dir.is_dir() {
        verify(plan, &dir, cancel)?;
        return Ok(dir);
    }
    let parent = dir.parent().context("missing prepared source parent")?;
    fs::create_dir_all(parent)?;
    let temp = tempfile::tempdir_in(parent)?;
    split_input(plan, opts, temp.path(), cancel)?;
    let files = stamps(plan, temp.path(), cancel)?;
    ensure!(media::stamp(&plan.source)? == plan.stamp, "source changed during preparation");
    fs::write(temp.path().join("segments.json"), serde_json::to_vec(&files)?)?;
    fs::rename(temp.path(), &dir)?;
    Ok(dir)
}
