#[cfg(target_os = "linux")]
use std::{ffi::OsString, path::PathBuf, process::ExitCode};

#[cfg(target_os = "linux")]
fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).peekable();
    match args.peek().and_then(|arg| arg.to_str()) {
        Some("--pdf-worker") => {
            args.next();
            let parent = args.next().and_then(|arg| arg.to_str()?.parse().ok());
            let library = args.next().map(PathBuf::from);
            let path = args.next().map(PathBuf::from);
            if let (Some(parent), Some(library), Some(path)) = (parent, library, path)
                && args.next().is_none()
            {
                return match xview_worker::run_pdf(&path, &library, parent) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("{error}");
                        ExitCode::FAILURE
                    }
                };
            }
            return ExitCode::from(2);
        }
        Some(worker @ ("--image-worker" | "--frame-worker")) => {
            let play = worker == "--frame-worker";
            args.next();
            return match image_worker(play, args) {
                Some(Ok(())) => ExitCode::SUCCESS,
                Some(Err(error)) => {
                    eprintln!("{error}");
                    ExitCode::FAILURE
                }
                None => ExitCode::from(2),
            };
        }
        // For the installer: the photo types that this computer's libraries can open.
        Some("--photo-mime-types") => {
            println!("{}", xview_worker::photo_mime_types());
            return ExitCode::SUCCESS;
        }
        Some("-h" | "--help") => {
            println!("Usage: xview [--] [PATH…]");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    let paths = match paths(args.collect()) {
        Ok(paths) => paths,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(2);
        }
    };
    // Reuse the running build if a package update replaces the executable on disk.
    let executable = PathBuf::from("/proc/self/exe");
    gpui_platform::application().run(move |cx| {
        if let Err(error) = xview_ui::open_window(executable, paths, cx) {
            eprintln!("Could not open xview: {error}");
            cx.quit();
        }
    });
    ExitCode::SUCCESS
}

/// `PARENT ROTATION PATH [LEFT TOP RIGHT BOTTOM VIEW]`, or None when they make no sense.
#[cfg(target_os = "linux")]
fn image_worker(
    play: bool,
    mut args: impl Iterator<Item = OsString>,
) -> Option<Result<(), Box<dyn std::error::Error>>> {
    let parent = args.next()?.to_str()?.parse().ok()?;
    let rotation = args.next()?.to_str()?.parse().ok()?;
    let path = PathBuf::from(args.next()?);
    let mut edit = xview_core::image_edit::ImageEdit {
        rotation,
        ..Default::default()
    };
    let mut view = 0;
    let mut rest = args.peekable();
    if rest.peek().is_some() {
        for part in &mut edit.crop {
            *part = rest.next()?.to_str()?.parse().ok()?;
        }
        view = rest.next()?.to_str()?.parse().ok()?;
    }
    if rest.next().is_some() {
        return None;
    }
    Some(if play {
        xview_worker::run_frames(&path, edit, view, parent)
    } else {
        xview_worker::run(&path, edit, view, parent)
    })
}

#[cfg(target_os = "linux")]
fn paths(mut args: Vec<OsString>) -> std::io::Result<Vec<PathBuf>> {
    if args.first().is_some_and(|arg| arg == "--") {
        args.remove(0);
    } else if args
        .first()
        .is_some_and(|arg| arg.as_encoded_bytes().starts_with(b"-"))
    {
        return Err(std::io::Error::other(
            "Unknown option. Use -- before a path beginning with '-'",
        ));
    }
    let cwd = std::env::current_dir()?;
    Ok(args.into_iter().map(|path| cwd.join(path)).collect())
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("This version of xview requires Linux");
    std::process::ExitCode::FAILURE
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    #[test]
    fn command_line_keeps_leading_dash_spaces_and_raw_path_bytes() {
        let name = b"-test photo \xff.png";
        let args = vec![OsString::from("--"), OsString::from_vec(name.to_vec())];
        let paths = paths(args).unwrap();
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0].file_name().unwrap().as_bytes(), name);
    }
}
