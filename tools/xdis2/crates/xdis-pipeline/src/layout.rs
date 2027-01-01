//! Scratch, the same layout on every host (plan.md §4.6):
//!
//! ```text
//! <scratch>/xdis2/
//!   runtime/frames.vpy, ocr.py          the scripts this build runs
//!   sources/<source-key>/source-index…  BestSource's index, shared by every job of the source
//!   pieces/<source-key>/00014.mkv        a chunk's piece of the source (G27), and its index
//!   jobs/<job>/chunks/00014.mkv          verified chunks (+ .partial.mkv while encoding)
//!   jobs/<job>/audio/audio.mka
//!   jobs/<job>/subs/<track>.srt
//!   jobs/<job>/mux/assembled.mkv
//! ```

use std::io;
use std::path::{Path, PathBuf};
use xdis_core::TaskKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub root: PathBuf,
}

impl Layout {
    pub fn new(scratch: &Path) -> Layout {
        Layout {
            root: scratch.join("xdis2"),
        }
    }

    pub fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn frames_vpy(&self) -> PathBuf {
        self.runtime().join("frames.vpy")
    }

    pub fn ocr_py(&self) -> PathBuf {
        self.runtime().join("ocr.py")
    }

    pub fn font(&self, name: &str) -> PathBuf {
        self.runtime().join(name)
    }

    /// Writes this build's scripts and fonts, if what is there differs.
    pub fn install_scripts(&self) -> io::Result<()> {
        std::fs::create_dir_all(self.runtime())?;
        for (path, text) in [
            (self.frames_vpy(), crate::FRAMES_VPY.as_bytes()),
            (self.ocr_py(), crate::OCR_PY.as_bytes()),
            (self.font(crate::ass::FONTS[0].0), crate::ass::FONTS[0].1),
            (self.font(crate::ass::FONTS[1].0), crate::ass::FONTS[1].1),
        ] {
            if std::fs::read(&path).ok().as_deref() != Some(text) {
                crate::files::write_atomic(&path, text)?;
            }
        }
        Ok(())
    }

    pub fn source_dir(&self, source_key: &str) -> PathBuf {
        self.root.join("sources").join(source_key)
    }

    pub fn source_uploads(&self) -> PathBuf {
        self.root.join("source-uploads")
    }

    /// BestSource's `cachepath`: a prefix, to which it adds its own suffix.
    pub fn index_prefix(&self, source_key: &str) -> PathBuf {
        self.source_dir(source_key).join("source-index")
    }

    /// The file BestSource makes of `index_prefix` for one track.
    pub fn index_file(&self, source_key: &str, track: u32) -> PathBuf {
        self.source_dir(source_key)
            .join(format!("source-index.{track}.bsindex"))
    }

    /// A chunk's piece of a source (backlog.md G27): only its video, cut from keyframes.
    pub fn piece(&self, source_key: &str, chunk: u32) -> PathBuf {
        self.root
            .join("pieces")
            .join(source_key)
            .join(format!("{chunk:05}.mkv"))
    }

    /// BestSource's `cachepath` for a piece: its own, as a piece is another file.
    pub fn piece_index_prefix(&self, source_key: &str, chunk: u32) -> PathBuf {
        self.root
            .join("pieces")
            .join(source_key)
            .join(format!("{chunk:05}-index"))
    }

    pub fn job_dir(&self, job: i64) -> PathBuf {
        self.root.join("jobs").join(job.to_string())
    }

    pub fn chunks_dir(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("chunks")
    }

    pub fn chunk(&self, job: i64, index: u32) -> PathBuf {
        self.chunks_dir(job).join(format!("{index:05}.mkv"))
    }

    pub fn concat(&self, job: i64) -> PathBuf {
        self.chunks_dir(job).join("encoded.ffconcat")
    }

    pub fn audio(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("audio").join("audio.mka")
    }

    pub fn subs_dir(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("subs")
    }

    pub fn sub(&self, job: i64, track: u32) -> PathBuf {
        self.subs_dir(job).join(format!("{track}.srt"))
    }

    /// What the readers said about each line of the track.
    pub fn reading(&self, job: i64, track: u32) -> PathBuf {
        self.subs_dir(job).join(format!("{track}.json"))
    }

    /// The track as the joined file gets it, when it has a look of its own.
    pub fn styled(&self, job: i64, track: u32) -> PathBuf {
        self.subs_dir(job).join(format!("{track}.ass"))
    }

    pub fn mux(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("mux").join("assembled.mkv")
    }

    /// The joined picture with its Dolby Vision, until the mux is done.
    pub fn dovi(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("mux").join("dovi.mkv")
    }

    pub fn artifact(&self, job: i64, kind: TaskKind, ordinal: u32) -> Option<PathBuf> {
        Some(match kind {
            TaskKind::Encode => self.chunk(job, ordinal),
            TaskKind::Audio => self.audio(job),
            TaskKind::Subs => self.sub(job, ordinal),
            TaskKind::Mux => self.mux(job),
            TaskKind::Index => return None,
        })
    }

    pub fn collection(&self, job: i64) -> PathBuf {
        self.job_dir(job).join("collected")
    }

    pub fn collected(&self, job: i64, task: i64, epoch: i64, kind: TaskKind) -> Option<PathBuf> {
        let ext = match kind {
            TaskKind::Encode => "mkv",
            TaskKind::Audio => "mka",
            TaskKind::Subs => "srt",
            TaskKind::Index | TaskKind::Mux => return None,
        };
        Some(self.collection(job).join(format!("{task}-{epoch}.{ext}")))
    }

    pub fn mux_uploads(&self) -> PathBuf {
        self.root.join("mux-uploads")
    }

    pub fn mux_upload(&self, job: i64, task: i64, epoch: i64) -> PathBuf {
        self.mux_uploads().join(format!("{job}.{task}.{epoch}"))
    }

    /// Where a task writes before its result is checked: `00014.mkv` → `00014.partial.mkv`.
    pub fn partial(path: &Path) -> PathBuf {
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        match path.extension() {
            Some(ext) => path.with_file_name(format!("{stem}.partial.{}", ext.to_string_lossy())),
            None => path.with_file_name(format!("{stem}.partial")),
        }
    }
}
