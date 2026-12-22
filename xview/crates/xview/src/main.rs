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
        Some("--image-worker") => {
            args.next();
            let parent = args.next().and_then(|arg| arg.to_str()?.parse().ok());
            let rotation = args.next().and_then(|arg| arg.to_str()?.parse().ok());
            let path = args.next().map(PathBuf::from);
            let crop_args: Vec<_> = args.collect();
            let crop = if crop_args.is_empty() {
                Some(xview_core::image_edit::ImageEdit::default().crop)
            } else {
                crop_args
                    .iter()
                    .map(|arg| arg.to_str()?.parse().ok())
                    .collect::<Option<Vec<f32>>>()
                    .and_then(|crop| crop.try_into().ok())
            };
            if let (Some(parent), Some(rotation), Some(path), Some(crop)) =
                (parent, rotation, path, crop)
            {
                let edit = xview_core::image_edit::ImageEdit { crop, rotation };
                return match xview_worker::run(&path, edit, parent) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(error) => {
                        eprintln!("{error}");
                        ExitCode::FAILURE
                    }
                };
            }
            return ExitCode::from(2);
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
