//! Help topics, derived from the same capabilities that validate jobs.

use crate::{Cli, stdout};
use clap::{CommandFactory, ValueEnum};
use std::fmt::Write as _;
use std::io::Write as _;
use std::sync::OnceLock;
use xc_core::Result;
use xc_core::archive::Format;
use xc_core::capabilities::{self, Availability, Build, LevelUnit, Levels, Preset, WriteTo};
use xc_core::codec::Filter;

pub const SEE_ALSO: &str = "See also: man xc.";

macro_rules! examples {
    ($($line:literal),+ $(,)?) => {
        concat!("Examples:\n", $("  ", $line, "\n",)+ "\nSee also: man xc.")
    };
}

pub const ROOT_EXAMPLES: &str = examples!(
    "xc create backup.tar.zst project/",
    "xc extract backup.tar.zst -C restored/",
    "xc create - --format tar.gz project/ | xc list -",
    "xc info backup.tar.zst",
    "xc cat backup.tar.zst project/README.md",
    "xc compress input.log",
    "xc -c project",
    "xc project.tar.zst",
    "xc help formats",
);
pub const CREATE_EXAMPLES: &str = examples!(
    "xc create daily.tar.zst project/ --manifest --exclude '*.tmp'",
    "xc create release.tar.zst project/ --reproducible --sign release",
    "xc create app.tar.zst -C build --as out=app-1.2 LICENSE",
    "xc create - --format tar.gz project/ | xc list -",
);
pub const LIST_EXAMPLES: &str = examples!(
    "xc list backup.tar.zst",
    "xc list backup.tar.zst project/ --exclude '**/*.rs'",
    "xc list - < backup.tar.gz",
);
pub const VERIFY_EXAMPLES: &str = examples!(
    "xc verify backup.tar.zst",
    "xc verify backup.tar.gz",
    "xc verify private.tar.zst.age --members",
);
pub const SIGN_EXAMPLES: &str = examples!(
    "xc sign backup.tar.zst --key release",
    "xc verify backup.tar.zst --key release",
);
pub const KEY_EXAMPLES: &str = examples!(
    "xc key new --sign release",
    "xc key show --sign release > release.xc-sign.pub",
    "xc key trust release release.xc-sign.pub --for 'release-*.tar.zst'",
);
pub const REKEY_EXAMPLES: &str = examples!(
    "xc rekey private.tar.zst.age --add -r new-laptop",
    "xc rekey private.tar.zst.age -r laptop -r new-laptop",
    "xc rekey private.tar.zst.age --fresh-key -r laptop",
    "xc rekey backups/ --recursive --keep-going -r laptop",
);
pub const MANIFEST_EXAMPLES: &str = examples!(
    "xc manifest backup.tar.gz --hash blake3,sha256 > backup.tar.gz.manifest",
    "xc manifest backup.tar.zst --export sha256sum > restored.sha256",
    "xc manifest - < backup.tar.zst",
    "xc manifest --dupes backup.tar.zst",
);
pub const CONVERT_EXAMPLES: &str = examples!(
    "xc convert backup.tar.gz converted.tar.zst",
    "xc convert backup.tar.zst converted.tar.gz",
    "xc convert backup.zip private.tar.zst.age -r laptop",
);
pub const RECOMPRESS_EXAMPLES: &str = examples!(
    "xc recompress backup.tar.gz --format tar.zst -o smaller.tar.zst",
    "xc recompress backup.tar.zst --level 9",
);
pub const APPEND_EXAMPLES: &str = examples!(
    "xc append backup.tar.zst notes.txt",
    "xc append backup.tar.zst input.log"
);
pub const GREP_EXAMPLES: &str = examples!(
    "xc grep readme backup.tar.zst",
    "xc grep -in 'fn main' backup.tar.gz"
);
pub const DESKTOP_EXAMPLES: &str = examples!(
    "xc desktop install",
    "xc desktop install --for dolphin",
    "xc desktop remove",
);
pub const CATALOG_EXAMPLES: &str = examples!("xc catalog .", "xc catalog project --json",);
pub const SUM_EXAMPLES: &str = examples!(
    "xc sum backup.tar.zst",
    "xc sum backup.tar.zst project/README.md --hash sha512",
);
pub const FIND_EXAMPLES: &str = examples!(
    "xc find --hash notes.txt .",
    "xc find --name '*.md' backup.tar.zst",
);
pub const DIFF_EXAMPLES: &str = examples!(
    "xc diff backup.tar.gz backup.tar.zst",
    "xc diff backup.tar.zst . --content",
);
pub const ADD_EXAMPLES: &str = examples!(
    "xc add backup.tar.zst notes.txt --dry-run",
    "xc add backup.tar.gz input.log --dry-run"
);
pub const RM_EXAMPLES: &str = examples!(
    "xc rm backup.tar.zst project/README.md --dry-run",
    "xc rm backup.tar.gz project/src --dry-run"
);
pub const MV_EXAMPLES: &str = examples!(
    "xc mv backup.tar.zst project/README.md README.md --dry-run",
    "xc mv backup.tar.gz project/src code --dry-run"
);
pub const INFO_EXAMPLES: &str =
    examples!("xc info backup.tar.zst", "xc info --json backup.tar.gz",);
pub const CAT_EXAMPLES: &str = examples!(
    "xc cat backup.tar.zst project/README.md",
    "xc cat backup.tar.gz project/README.md project/src/main.rs > restored.txt",
);
pub const VIEW_EXAMPLES: &str = examples!(
    "xc view backup.tar.zst project/README.md",
    "xc view backup.tar.gz project/src/main.rs > restored.txt",
);
pub const BROWSE_EXAMPLES: &str = examples!(
    "xc browse backup.tar.zst",
    "xc browse backup.tar.gz -C restored/",
);
pub const EXTRACT_EXAMPLES: &str = examples!(
    "xc extract backup.tar.zst -C restored/",
    "xc extract backup.tar.gz --here --skip-existing --dry-run",
    "xc extract backup.tar.gz --strip-components 1 --sums backup.tar.gz.sha256 -C contents/",
    "xc extract backup.tar.zst project/src --glob '**/*.md' -C selected/",
);
pub const COMPRESS_EXAMPLES: &str = examples!(
    "xc compress input.log",
    "xc compress -o notes.xz notes.txt",
    "xc compress -c --format gz < input.log - > from-pipe.gz",
);
pub const DECOMPRESS_EXAMPLES: &str = examples!(
    "xc decompress input.log.xz -o restored.log",
    "xc decompress -c - < input.log.gz > restored-from-pipe.log",
);
pub const TEST_EXAMPLES: &str = examples!("xc test backup.tar.zst", "xc t - < backup.tar.gz");
pub const WORKER_EXAMPLES: &str = examples!(
    "xc worker",
    r#"  {"type":"hello","protocol":1}"#,
    r#"  {"type":"start","request":{"op":"open","archive":"backup.tar.zst"}}"#,
    "",
    "xc worker",
    r#"  {"type":"hello","protocol":1}"#,
    r#"  {"type":"start","request":{"op":"list","archive":"backup.tar.gz"}}"#,
);
pub const CONFIG_EXAMPLES: &str =
    examples!("xc config", "xc config --json", "xc config --example",);
pub const DOCTOR_EXAMPLES: &str = examples!("xc doctor", "xc doctor --json",);
pub const HELP_EXAMPLES: &str = examples!("xc help extract", "xc help formats", "xc help presets",);

#[derive(Clone, Copy, ValueEnum)]
pub enum Topic {
    #[value(alias = "c")]
    Create,
    Verify,
    Sign,
    Key,
    Rekey,
    Manifest,
    Convert,
    Recompress,
    Append,
    Add,
    Rm,
    Mv,
    Grep,
    Diff,
    Find,
    Sum,
    Catalog,
    Desktop,
    #[value(aliases = ["l", "ls"])]
    List,
    #[value(alias = "i")]
    Info,
    Cat,
    View,
    Browse,
    #[value(alias = "x")]
    Extract,
    Compress,
    Decompress,
    #[value(alias = "t")]
    Test,
    Worker,
    Config,
    Doctor,
    Help,
    Formats,
    Levels,
    Presets,
}

pub fn run(topic: Option<Topic>) -> Result<()> {
    let mut out = stdout::stdout();
    match topic {
        Some(Topic::Formats) => out.write_all(formats(&Build::current()).as_bytes())?,
        Some(Topic::Levels) => out.write_all(levels().as_bytes())?,
        Some(Topic::Presets) => out.write_all(presets(&Build::compiled()).as_bytes())?,
        _ => {
            let mut command = Cli::command();
            command.build();
            let target = if let Some(topic) = topic {
                let value = topic.to_possible_value().expect("every topic is named");
                command
                    .find_subcommand_mut(value.get_name())
                    .expect("command topic exists")
            } else {
                &mut command
            };
            target.write_long_help(&mut out)?;
        }
    }
    out.flush()?;
    Ok(())
}

pub fn suffix_label(suffixes: &[&str]) -> String {
    match suffixes {
        [] => String::new(),
        [main] => (*main).to_owned(),
        [main, aliases @ ..] => format!("{main} ({})", aliases.join(", ")),
    }
}

fn level_label(levels: Option<Levels>) -> String {
    let Some(Levels {
        min,
        max,
        default,
        unit,
    }) = levels
    else {
        return "none".into();
    };
    match unit {
        LevelUnit::Effort => format!("{min}–{max} (default {default})"),
        LevelUnit::BlockMib => format!("{min}–{max} MiB blocks (default {default} MiB)"),
    }
}

fn archive_ranges() -> String {
    let build = Build::compiled();
    capabilities::formats()
        .into_iter()
        .map(|format| {
            format!(
                "{:<9} {}",
                format.name(),
                level_label(format.support_with(&build).levels)
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn stream_ranges() -> String {
    Filter::STREAMS
        .into_iter()
        .map(|filter| format!("{:<9} {}", filter.name(), level_label(filter.levels())))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn archive_level_help() -> &'static str {
    static HELP: OnceLock<String> = OnceLock::new();
    HELP.get_or_init(|| format!(
        "Override the format's default compression level. Omit --level for the default.\n\n{}\n\nZIP level 0 stores files without compression. See xc help levels for measured trade-offs.",
        archive_ranges(),
    ))
}

pub fn stream_level_help() -> &'static str {
    static HELP: OnceLock<String> = OnceLock::new();
    HELP.get_or_init(|| format!(
        "Override the codec's default compression level. Omit --level for the default.\n\n{}\n\nSee xc help levels for measured trade-offs.",
        stream_ranges(),
    ))
}

fn available(value: &Availability) -> String {
    match value {
        Availability::Available => "yes".into(),
        Availability::NotInBuild { feature } => format!("no (needs the {feature} feature)"),
        Availability::HelperMissing { helper } => format!("no (needs {helper} on PATH)"),
        _ => "no".into(),
    }
}

fn formats(build: &Build) -> String {
    let mut out = String::from(
        "Formats available to this xc build\n\nArchives (xc create, list, extract, info, cat)\n",
    );
    for format in capabilities::formats() {
        let support = format.support_with(build);
        let level = support.levels.map_or_else(
            || "none".into(),
            |level| {
                let unit = if level.unit == LevelUnit::BlockMib {
                    " MiB blocks"
                } else {
                    ""
                };
                format!("{}{unit}", level.default)
            },
        );
        let create = available(&support.create);
        let browse = if format == Format::Zip {
            "yes".into()
        } else {
            available(&support.list)
        };
        let _ = writeln!(
            out,
            "  {:<9} {:<27} default level: {level}",
            format.name(),
            suffix_label(format.suffixes())
        );
        let _ = writeln!(out, "    Create: {create}");
        let _ = writeln!(out, "    List/extract: {}", available(&support.list));
        let _ = writeln!(out, "    Info/cat: {browse}");
        if support.create.is_available() && support.write_to != WriteTo::Stream {
            let _ = writeln!(
                out,
                "    Creation is {} before writing to stdout.",
                if support.write_to == WriteTo::Staged {
                    "staged"
                } else {
                    "buffered"
                }
            );
        }
    }
    out.push_str("\nList/extract accept tar from stdin (-). ZIP, 7z, and RAR need named files.\nInfo/cat need named files in all formats. Encrypted entries cannot be extracted.\n\nRaw streams (xc compress, decompress)\n");
    for filter in Filter::STREAMS {
        let level = filter.levels().map_or("none".into(), |levels| {
            let unit = if levels.unit == LevelUnit::BlockMib {
                " MiB blocks"
            } else {
                ""
            };
            format!("{}{unit}", levels.default)
        });
        let support = Format::Tar(filter).support_with(build);
        let _ = writeln!(
            out,
            "  {:<9} {:<27} default level: {level}",
            filter.name(),
            suffix_label(filter.suffixes()),
        );
        let _ = writeln!(
            out,
            "    Compress/decompress: {}",
            available(&support.create)
        );
    }
    out.push_str("\nRaw streams accept stdin and stdout (-) and do not store member names.\nUse --format when the output has no recognized suffix.\n\nSee also: xc help levels, man xc.\n");
    out
}

// Recorded measurements from bench/results/codecs-csearchv3.csv. The
// benchmark times the codec only, not a filesystem walk or seekable tar writer.
struct Measurement {
    format: &'static str,
    level: u32,
    ratio: f64,
    seconds: f64,
}

const FAST: Measurement = Measurement {
    format: "tar.zst",
    level: 3,
    ratio: 4.4408,
    seconds: 3.592,
};
const MIDDLE: Measurement = Measurement {
    format: "tar.zst",
    level: 9,
    ratio: 4.7565,
    seconds: 9.829,
};
const DENSE_ZSTD: Measurement = Measurement {
    format: "tar.zst",
    level: 19,
    ratio: 4.9598,
    seconds: 318.538,
};
const BALANCED: Measurement = Measurement {
    format: "tar.xz",
    level: 6,
    ratio: 4.8949,
    seconds: 110.122,
};
const DENSE_XZ: Measurement = Measurement {
    format: "tar.xz",
    level: 9,
    ratio: 4.9915,
    seconds: 266.956,
};
const QUICK_XZ: Measurement = Measurement {
    format: "tar.xz",
    level: 1,
    ratio: 4.5304,
    seconds: 38.532,
};
const QUICK_BZIP3: Measurement = Measurement {
    format: "tar.bz3",
    level: 8,
    ratio: 4.9978,
    seconds: 338.237,
};
const MIDDLE_BZIP3: Measurement = Measurement {
    format: "tar.bz3",
    level: 16,
    ratio: 5.0611,
    seconds: 364.064,
};
const SMALLEST: Measurement = Measurement {
    format: "tar.bz3",
    level: 32,
    ratio: 5.1132,
    seconds: 375.111,
};

const BENCH_NOTE: &str = "Recorded codec-only results on the same 12.67 GB csearchv3 tar.\nRatio is input size divided by compressed size, so higher is smaller.\nThese times do not include building the tar or writing xc's seekable frames.\nSource: bench/results/codecs-csearchv3.csv (see docs/performance.md).\n";

fn levels() -> String {
    let mut out = format!(
        "Compression levels\n\nArchives (xc create)\n{}\n\nRaw streams (xc compress)\n{}\n\nPlain tar does not compress, and LZ4 has one way to. ZIP level 0 stores files without compression.\nFor bzip3, --level sets a block size in MiB, not compression effort.\n\nMeasured trade-offs\n{BENCH_NOTE}\n  Setting           Ratio    Encode\n",
        archive_ranges(),
        stream_ranges(),
    );
    for row in [FAST, MIDDLE, DENSE_ZSTD, BALANCED, DENSE_XZ, SMALLEST] {
        let _ = writeln!(
            out,
            "  {:<8} {:>2}        {:>5.2}×  {:>6.1} s",
            row.format, row.level, row.ratio, row.seconds
        );
    }
    out.push_str("\nSee also: xc help presets, man xc.\n");
    out
}

fn presets(build: &Build) -> String {
    let mut out = String::from(
        "Compression presets\n\n--fast, --balanced and --smallest choose the level for the format of the output.\n\n  Format     --fast  --balanced  --smallest\n",
    );
    let archives = Filter::STREAMS.map(Format::Tar);
    for format in archives
        .into_iter()
        .chain([Format::Zip, Format::SevenZip, Format::Rar])
    {
        let levels = Preset::ALL.map(|preset| preset.level(format));
        if let [Some(fast), Some(balanced), Some(smallest)] = levels {
            let _ = writeln!(
                out,
                "  {:<9} {fast:>7}  {balanced:>10}  {smallest:>10}",
                format.name(),
            );
        }
    }
    let _ = write!(
        out,
        "\nFor bzip3 the level is a block size in MiB.\n\nMeasured trade-offs\n{BENCH_NOTE}\n"
    );
    for (format, rows) in [
        ("tar.zst", [FAST, MIDDLE, DENSE_ZSTD]),
        ("tar.xz", [QUICK_XZ, BALANCED, DENSE_XZ]),
        ("tar.bz3", [QUICK_BZIP3, MIDDLE_BZIP3, SMALLEST]),
    ] {
        let _ = writeln!(out, "  {format}");
        for (name, row) in ["--fast", "--balanced", "--smallest"].iter().zip(rows) {
            let _ = writeln!(
                out,
                "    {name:<11} {:.2}×  {:>6.1} s",
                row.ratio, row.seconds
            );
        }
    }
    if !build.bzip3 {
        out.push_str("\nThis build can't write bzip3. It needs the experimental-bzip3 feature.\n");
    }
    out.push_str(
        "\nExamples\n  xc create daily.tar.zst project/ --fast\n  xc create keep.tar.zst project/ --balanced\n  xc create small.tar.xz project/ --smallest\n\nSee also: xc help formats, xc help levels, man xc.\n",
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_measurements_are_for_the_presets_levels() {
        for rows in [
            [FAST, MIDDLE, DENSE_ZSTD],
            [QUICK_XZ, BALANCED, DENSE_XZ],
            [QUICK_BZIP3, MIDDLE_BZIP3, SMALLEST],
        ] {
            for (preset, row) in Preset::ALL.into_iter().zip(rows) {
                let format = Format::from_path(std::path::Path::new(&format!("a.{}", row.format)));
                assert_eq!(
                    preset.level(format.unwrap()),
                    Some(row.level),
                    "{}",
                    row.format
                );
            }
        }
    }

    #[test]
    fn every_argument_has_help() {
        fn check(command: &clap::Command) {
            for arg in command.get_arguments() {
                assert!(
                    arg.get_help()
                        .is_some_and(|help| !help.to_string().trim().is_empty()),
                    "{}: {} has no short help",
                    command.get_name(),
                    arg.get_id()
                );
            }
            for child in command.get_subcommands() {
                check(child);
            }
        }
        let mut command = Cli::command();
        command.build();
        check(&command);
    }

    #[test]
    fn format_help_reflects_build_options_and_missing_helpers() {
        let full = formats(&Build::full());
        assert!(full.contains("Creation is staged before writing to stdout."));
        assert!(!full.contains("needs the experimental-bzip3 feature"));
        let missing = formats(&Build {
            rar: capabilities::HelperState::Missing,
            ..Build::full()
        });
        assert!(missing.contains("Create: no (needs rar on PATH)\n    List/extract: yes"));
    }
}
