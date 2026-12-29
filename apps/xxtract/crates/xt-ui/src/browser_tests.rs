use gpui::{AppContext, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window};
use std::{fs, io::Cursor, path::Path};
use xt_core::browse::{Column, Query};

use crate::{
    browser::{Browser, Menu, TabState},
    browser_view::BrowserFrame,
};

impl gpui::Render for BrowserFrame {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        self.element()
    }
}

pub(super) fn add_browser(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<Browser>) -> Browser,
) -> (Entity<Browser>, &mut VisualTestContext) {
    let (frame, cx) = cx.add_window_view(|window, cx| {
        let browser = cx.new(|cx| build(window, cx));
        BrowserFrame::new(browser, cx)
    });
    let browser = frame.read_with(cx, |frame, _| frame.browser.clone());
    (browser, cx)
}

#[cfg(debug_assertions)]
#[gpui::test]
fn add_dialog_publishes_encrypted_zip_and_7z_without_recording_the_password(
    cx: &mut TestAppContext,
) {
    use xt_core::engine::{
        archive::Format,
        browse::{ArchiveIndex, OpenOptions},
        job::Status,
        questions::Secret,
    };

    let scratch = tempfile::tempdir().unwrap();
    let source = scratch.path().join("notes.txt");
    fs::write(&source, b"encrypted share").unwrap();
    let records = scratch.path().join("jobs");
    // Dedicated fixture value. Neither backend receives it in its arguments or environment.
    const ZIP_PASSWORD: &str = "fixture sharing phrase for zip";
    const SEVEN_ZIP_PASSWORD: &str = "café 雪 fixture share";
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![], window, cx);
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    for (ordinal, (format, suffix, fixture_password)) in [
        (Format::Zip, "zip", ZIP_PASSWORD),
        (Format::SevenZip, "7z", SEVEN_ZIP_PASSWORD),
    ]
    .into_iter()
    .enumerate()
    {
        let archive = scratch.path().join(format!("notes.txt.{suffix}"));
        cx.update(|window, app| {
            view.update(app, |browser, cx| {
                browser.open_create_dialog(vec![source.clone()], window, cx);
            });
        });
        wait_for_job_state(&view, cx, |browser| {
            browser
                .create_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.can_create())
        });
        change(&view, cx, |browser, cx| {
            browser.set_create_format(format, cx)
        });
        click_debug(cx, "create-tab-encryption");
        click_debug(cx, "create-enable-encryption");
        click_debug(cx, "create-password");
        cx.simulate_input(fixture_password);
        click_debug(cx, "create-confirm-password");
        cx.simulate_input("a mismatched fixture");
        click_debug(cx, "create-submit");
        assert!(!archive.exists());
        assert!(view.read_with(cx, |browser, cx| {
            browser
                .create_dialog
                .as_ref()
                .unwrap()
                .password_error(cx)
                .is_some()
        }));
        click_debug(cx, "create-confirm-password");
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(fixture_password);
        click_debug(cx, "create-submit");
        wait_for_job_state(&view, cx, |browser| {
            browser
                .jobs
                .shown()
                .is_some_and(|card| card.view.status().is_some())
        });
        view.read_with(cx, |browser, _| {
            let result = browser.jobs.shown().unwrap().view.result.as_ref().unwrap();
            assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
        });
        let password = Secret::new(fixture_password.as_bytes());
        let index = ArchiveIndex::open_with(
            &archive,
            &OpenOptions::new().password(password.clone()).unwrap(),
        )
        .unwrap();
        assert_eq!(index.info().encrypted_headers, format == Format::SevenZip);
        let member = index.entries().next().unwrap();
        assert!(member.encrypted);
        assert_eq!(index.preview(member.id, 64).unwrap(), b"encrypted share");

        if let Some(seven_zip) = std::env::var_os("XXTRACT_TEST_7ZIP") {
            use std::{
                io::Write as _,
                process::{Command, Stdio},
            };
            let extracted = scratch.path().join(format!("reference-{suffix}"));
            for operation in ["t", "x"] {
                let mut command = Command::new(&seven_zip);
                command
                    .args([operation, "-sccUTF-8"])
                    .arg(&archive)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                if operation == "x" {
                    let mut destination = std::ffi::OsString::from("-o");
                    destination.push(&extracted);
                    command.arg(destination);
                }
                let mut child = command.spawn().unwrap();
                {
                    let mut stdin = child.stdin.take().unwrap();
                    stdin.write_all(password.expose()).unwrap();
                    stdin.write_all(b"\n").unwrap();
                }
                assert!(
                    child.wait().unwrap().success(),
                    "7-Zip failed operation {operation} for the encrypted {suffix} fixture"
                );
            }
            assert_eq!(
                fs::read(extracted.join("notes.txt")).unwrap(),
                b"encrypted share"
            );
        }
        wait_for_job_state(&view, cx, |_| {
            fs::read_dir(&records)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
                .count()
                == ordinal + 1
        });
        click_debug(cx, "extract-result-close");
    }
    let logs: Vec<_> = fs::read_dir(&records)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(
        logs.iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .count(),
        2
    );
    for path in logs {
        let bytes = fs::read(path).unwrap();
        for password in [ZIP_PASSWORD, SEVEN_ZIP_PASSWORD] {
            assert!(
                !bytes
                    .windows(password.len())
                    .any(|w| w == password.as_bytes())
            );
        }
    }
    assert_eq!(fs::read(source).unwrap(), b"encrypted share");
}

#[cfg(debug_assertions)]
#[track_caller]
pub(super) fn wait_for_job_state(
    view: &Entity<Browser>,
    cx: &mut VisualTestContext,
    condition: impl Fn(&Browser) -> bool,
) {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(3);
    while !view.read_with(cx, |browser, _| condition(browser)) {
        assert!(
            Instant::now() < deadline,
            "archive job did not reach expected state"
        );
        cx.executor().advance_clock(Duration::from_millis(34));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn archive_view_modes_keep_folder_cursor_keyboard_grid_and_preferences(cx: &mut TestAppContext) {
    use xt_core::state::ViewMode;
    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("many.tar");
    let second = scratch.path().join("another.tar");
    let rows: Vec<_> = (0..147).map(|i| format!("nested/item{i:03}.txt")).collect();
    fixture(
        &archive,
        &rows.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    fixture(&second, &["other.txt"]);

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![archive.clone(), second.clone()], window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1440.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| {
        b.tabs.len() == 2 && b.tabs.iter().all(|t| t.session().is_some())
    });
    let ids = view.read_with(cx, |b, _| [b.tabs[0].id, b.tabs[1].id]);
    change(&view, cx, |b, cx| b.set_active(ids[0], cx));
    let nested = view.read_with(cx, |b, _| b.tab().unwrap().view.rows[0].id);
    change(&view, cx, |b, cx| b.navigate(nested, cx));
    wait_for_job_state(&view, cx, |b| b.tab().unwrap().view.rows.len() == 147);
    let first = view.read_with(cx, |b, _| b.tab().unwrap().view.rows[0].id);
    change(&view, cx, |b, cx| {
        b.select_row(first, Modifiers::default(), cx)
    });
    cx.simulate_keystrokes("ctrl-2");
    assert!(cx.debug_bounds("archive-compact-list").is_some());
    assert!(cx.debug_bounds("file-list-header").is_none());
    let columns = view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        assert_eq!(tab.dir, nested);
        assert_eq!(tab.selection.cursor, Some(first));
        tab.visual_columns
    });
    assert!(columns > 1);
    cx.simulate_keystrokes("right down");
    cx.simulate_modifiers_change(Modifiers {
        shift: true,
        ..Modifiers::default()
    });
    cx.simulate_keystrokes("shift-right");
    cx.simulate_modifiers_change(Modifiers::default());
    let picked = view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        assert_eq!(tab.selection.cursor, Some(tab.view.rows[columns + 2].id));
        assert_eq!(tab.selection.count, 2);
        tab.selection.cursor
    });
    cx.simulate_keystrokes("ctrl-3");
    assert!(cx.debug_bounds("archive-thumbnails").is_some());
    assert!(view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        tab.mode == ViewMode::Thumbnails
            && tab.dir == nested
            && tab.selection.count == 2
            && tab.selection.cursor == picked
    }));
    cx.simulate_keystrokes("end");
    let last = view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        assert_eq!(tab.selection.cursor, Some(tab.view.rows.last().unwrap().id));
        tab.selection.cursor.unwrap()
    });
    cx.simulate_resize(gpui::size(gpui::px(820.), gpui::px(700.)));
    let last_label = Box::leak(format!("member-{}", last.0).into_boxed_str());
    assert!(cx.debug_bounds(last_label).is_some());
    cx.simulate_keystrokes("ctrl-1");
    assert!(cx.debug_bounds("file-list-header").is_some());
    cx.simulate_keystrokes("ctrl-2");
    change(&view, cx, |b, cx| b.set_active(ids[1], cx));
    assert!(cx.debug_bounds("file-list-header").is_some());
    change(&view, cx, |b, cx| {
        b.close(ids[0], cx);
        b.open(archive.clone(), cx);
    });
    wait_for_job_state(&view, cx, |b| {
        b.tab().is_some_and(|tab| tab.session().is_some())
    });
    assert_eq!(
        view.read_with(cx, |b, _| b.tab().unwrap().mode),
        ViewMode::List
    );
    assert!(cx.debug_bounds("archive-compact-list").is_some());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn archive_page_keys_follow_visible_lines_in_all_views(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("Pages.tar");
    let rows: Vec<_> = (0..240).map(|i| format!("entry{i:03}.txt")).collect();
    fixture(
        &archive,
        &rows.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![archive], window, cx));
    wait_for_job_state(&view, cx, |b| {
        b.tab().unwrap().view.rows.len() == rows.len()
    });
    let list = view.read_with(cx, |b, _| b.list_focus.clone());
    cx.update(|window, app| list.focus(window, app));

    for mode in ["ctrl-1", "ctrl-2", "ctrl-3"] {
        cx.simulate_keystrokes(mode);
        let mut previous_step = None;
        for height in [900., 600.] {
            cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(height)));
            cx.simulate_keystrokes("home");
            let (columns, viewport_height, first, second) = view.read_with(cx, |b, _| {
                let tab = b.tab().unwrap();
                let columns = tab.visual_columns;
                let viewport = tab.scroll.0.borrow().base_handle.bounds();
                let selector = |index: usize| {
                    Box::leak(format!("member-{}", tab.view.rows[index].id.0).into_boxed_str())
                };
                (
                    columns,
                    viewport.size.height,
                    selector(0),
                    selector(columns),
                )
            });
            let pitch =
                cx.debug_bounds(second).unwrap().top() - cx.debug_bounds(first).unwrap().top();
            let step = (viewport_height / pitch) as usize * columns;
            assert!(step > columns, "{mode} at height {height}");
            assert!(previous_step.is_none_or(|old| step < old), "{mode}");
            previous_step = Some(step);

            cx.simulate_modifiers_change(Modifiers {
                shift: true,
                ..Modifiers::default()
            });
            cx.simulate_keystrokes("shift-pagedown");
            cx.simulate_modifiers_change(Modifiers::default());
            view.read_with(cx, |b, _| {
                let tab = b.tab().unwrap();
                assert_eq!(tab.selection.cursor, Some(tab.view.rows[step].id), "{mode}");
                assert_eq!(tab.selection.count, step + 1);
            });
            cx.simulate_keystrokes("pageup");
            view.read_with(cx, |b, _| {
                let tab = b.tab().unwrap();
                assert_eq!(tab.selection.cursor, Some(tab.view.rows[0].id));
                assert_eq!(tab.selection.count, 1);
            });
        }
    }

    cx.simulate_keystrokes("ctrl-1 escape");
    let anchor = view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        assert!(tab.selection.cursor.is_none());
        Box::leak(format!("member-{}", tab.view.rows[60].id.0).into_boxed_str())
    });
    change(&view, cx, |b, cx| {
        b.tab()
            .unwrap()
            .scroll
            .scroll_to_item_strict(60, gpui::ScrollStrategy::Top);
        cx.notify();
    });
    assert!(cx.debug_bounds(anchor).is_some());
    cx.simulate_keystrokes("ctrl-2");
    let scroll_origin = cx.debug_bounds("archive-compact-list").unwrap().top();
    let entry = cx
        .debug_bounds(anchor)
        .expect("scrolled entry remains visible");
    assert!(entry.top() < scroll_origin + crate::scale::px(29.));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn thumbnail_grid_decodes_visible_members_and_skips_large_or_corrupt_inputs(
    cx: &mut TestAppContext,
) {
    use crate::thumbnail::Key;
    use std::io::{Read, Seek, SeekFrom, Write};
    use xt_core::{engine::cancel::CancelToken, state::ViewMode};

    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("thumbnails.tar");
    let mut tar = tar::Builder::new(fs::File::create(&archive).unwrap());
    let mut png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        800,
        400,
        image::Rgba([231, 6, 33, 255]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let png = png.into_inner();
    let mut append = |path: &str, len: u64, reader: &mut dyn Read| {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(len);
        header.set_cksum();
        tar.append_data(&mut header, path, reader).unwrap();
    };
    append("0000-valid.PNG", png.len() as u64, &mut png.as_slice());
    append("0001-malformed.jpg", 4, &mut "nope".as_bytes());
    for i in 3..155 {
        append(
            &format!("{i:04}-photo.png"),
            png.len() as u64,
            &mut png.as_slice(),
        );
    }
    // An actual over-limit member, backed by a hole instead of tens of MiB
    // of test writes. Replace the two end-of-archive blocks from tar::Builder.
    let mut file = tar.into_inner().unwrap();
    let too_large = 32_u64 * 1024 * 1024 + 1;
    let mut header = tar::Header::new_gnu();
    header.set_path("0002-oversized.png").unwrap();
    header.set_mode(0o644);
    header.set_size(too_large);
    header.set_cksum();
    file.seek(SeekFrom::End(-1024)).unwrap();
    file.write_all(header.as_bytes()).unwrap();
    file.seek(SeekFrom::Current(too_large.next_multiple_of(512) as i64))
        .unwrap();
    file.write_all(&[0u8; 1024]).unwrap();
    drop(file);

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![archive], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| {
        b.tab().is_some_and(|t| t.view.rows.len() == 155)
    });
    let (valid, malformed, far) = view.read_with(cx, |b, _| {
        let tab = b.tab().unwrap();
        assert!(Key::for_row(tab, &tab.view.rows[2]).is_none());
        [0, 1, 154]
            .map(|i| Key::for_row(tab, &tab.view.rows[i]).unwrap())
            .into()
    });
    cx.simulate_keystrokes("ctrl-3");
    wait_for_job_state(&view, cx, |b| {
        b.thumbnails.cached(valid) && b.thumbnails.cached(malformed)
    });
    let first_image = view.read_with(cx, |b, _| {
        assert_eq!(b.tab().unwrap().mode, ViewMode::Thumbnails);
        assert!(b.thumbnails.image(malformed).is_none());
        assert!(!b.thumbnails.cached(far));
        let image = b.thumbnails.image(valid).unwrap();
        assert_eq!(&image.as_bytes(0).unwrap()[..4], &[33, 6, 231, 255]);
        assert_eq!(image.as_bytes(0).unwrap().len(), 192 * 96 * 4);
        image
    });
    cx.simulate_keystrokes("end");
    wait_for_job_state(&view, cx, |b| b.thumbnails.image(far).is_some());
    cx.simulate_keystrokes("home");
    view.read_with(cx, |b, _| {
        assert!(std::sync::Arc::ptr_eq(
            &first_image,
            &b.thumbnails.image(valid).unwrap()
        ));
        let tab = b.tab().unwrap();
        let entry = tab.view.rows[0].entry.unwrap();
        assert!(
            tab.session()
                .unwrap()
                .read_small_member(entry, 4, &CancelToken::new())
                .unwrap()
                .is_none()
        );
    });
}

#[cfg(debug_assertions)]
pub(super) fn click_debug(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(center, Modifiers::default());
    cx.run_until_parked();
}

#[cfg(all(windows, debug_assertions))]
#[gpui::test]
fn explorer_setup_can_be_postponed_with_the_keyboard(cx: &mut TestAppContext) {
    use crate::settings_ui::ExplorerSetup;

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![], window, cx));
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            browser.offer_explorer_setup(window, cx);
        });
    });
    assert!(cx.debug_bounds("explorer-setup").is_none());
    cx.update(|window, app| {
        view.update(app, |browser, cx| browser.show_explorer_setup(window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("explorer-setup-hide").is_some());
    assert!(cx.debug_bounds("explorer-setup-show").is_some());
    let modal = view.read_with(cx, |browser, _| browser.modal_focus.clone());
    cx.simulate_keystrokes("tab");
    assert!(cx.update(|window, app| modal.contains_focused(window, app)));
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |browser, _| matches!(
        browser.explorer_setup,
        ExplorerSetup::Finished
    )));
    assert!(cx.debug_bounds("explorer-setup").is_none());
}

#[cfg(all(windows, debug_assertions))]
#[gpui::test]
fn explorer_settings_cancel_a_command_change_and_open_windows_defaults(cx: &mut TestAppContext) {
    use crate::settings_ui::ExplorerSettings;
    use gpui::{ScrollDelta, ScrollWheelEvent, TouchPhase, point, px};
    use xt_core::explorer::{ExplorerCommand, ExplorerCommands};

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![], window, cx));
    cx.simulate_resize(gpui::size(px(1360.), px(900.)));
    cx.simulate_keystrokes("ctrl-,");
    change(&view, cx, |browser, cx| {
        let commands = ExplorerCommands::default();
        browser.explorer_settings = Some(ExplorerSettings::Available {
            original: commands,
            edited: commands,
            save_error: None,
        });
        cx.notify();
    });
    let position = cx.debug_bounds("settings-reopen").unwrap().center();
    cx.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-512.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
    });
    click_debug(cx, "settings-explorer-here");
    view.read_with(cx, |browser, _| {
        let Some(ExplorerSettings::Available {
            original, edited, ..
        }) = &browser.explorer_settings
        else {
            panic!("Explorer settings were not loaded");
        };
        assert!(original.enabled(ExplorerCommand::ExtractHere));
        assert!(!edited.enabled(ExplorerCommand::ExtractHere));
    });
    click_debug(cx, "settings-windows-default-apps");
    assert_eq!(cx.opened_url().as_deref(), Some("ms-settings:defaultapps"));
    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |browser, _| browser.explorer_settings.is_none()));
    assert!(cx.debug_bounds("settings-dialog").is_none());
}

#[cfg(debug_assertions)]
mod late_stop {
    use super::*;
    use xt_core::{
        engine::{
            Result,
            diagnostics::Warning,
            job::{Engine, JobId, JobResult, Request, Status},
            questions::{Answer, OnConflict, QuestionId},
        },
        jobs::{JobRunner, JobUpdate},
        trash::TrashPolicy,
    };

    // Run one small real job, then withhold its result until the user clicks
    // Cancel. This places the click after publication but before the UI poll.
    #[derive(Default)]
    struct HoldCompletedJob {
        result: Option<JobResult>,
        release: bool,
        warning: Option<Warning>,
    }

    impl JobRunner for HoldCompletedJob {
        fn start(&mut self, request: Request) -> Result<JobId> {
            assert!(
                self.result.is_none() && !self.release,
                "unexpected follow-up job: {request:?}"
            );
            let mut result = Engine::new().run(request);
            assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
            result.warnings.extend(self.warning.take());
            self.result = Some(result);
            Ok(JobId(1))
        }

        fn drain(&mut self, _: JobId) -> Vec<JobUpdate> {
            if self.release
                && let Some(result) = self.result.take()
            {
                return vec![JobUpdate::Finished(Box::new(result))];
            }
            Vec::new()
        }

        fn answer(&mut self, _: JobId, _: QuestionId, _: Answer) -> Result<()> {
            panic!("the fixture does not ask questions")
        }

        fn cancel(&mut self, _: JobId) -> Result<()> {
            assert!(
                self.result.is_some(),
                "the job must have completed before Cancel"
            );
            self.release = true;
            Ok(())
        }
    }

    fn stop_after_output(view: &Entity<Browser>, cx: &mut VisualTestContext) {
        click_debug(cx, "extract-job-cancel");
        wait_for_job_state(view, cx, |browser| {
            browser
                .jobs
                .shown()
                .is_some_and(|job| job.view.status() == Some(Status::Succeeded))
        });
        assert!(cx.debug_bounds("job-finished-before-stop").is_some());
        assert!(cx.debug_bounds("extract-result-close").is_some());
    }

    #[gpui::test]
    fn late_cancel_keeps_created_archive_without_starting_verification(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("original.txt");
        let archive = scratch.path().join("original.txt.zip");
        fs::write(&source, b"original").unwrap();
        cx.update(crate::init);
        let (view, cx) = add_browser(cx, |window, cx| {
            let mut browser = Browser::new(Vec::new(), window, cx);
            browser.jobs.runner = Box::<HoldCompletedJob>::default();
            browser.open_create_dialog(vec![source.clone()], window, cx);
            browser
        });
        cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
        wait_for_job_state(&view, cx, |browser| {
            browser
                .create_dialog
                .as_ref()
                .is_some_and(|dialog| dialog.can_create() && dialog.verify_after)
        });
        click_debug(cx, "create-trash-sources");
        click_debug(cx, "create-submit");
        wait_for_job_state(&view, cx, |browser| browser.jobs.shown().is_some());
        let published = fs::read(&archive).unwrap();
        stop_after_output(&view, cx);
        assert!(cx.debug_bounds("trash-after-verification").is_none());
        assert_eq!(fs::read(source).unwrap(), b"original");
        assert_eq!(fs::read(archive).unwrap(), published);
    }

    #[gpui::test]
    fn late_cancel_keeps_extracted_files_and_stops_trash_and_the_batch(cx: &mut TestAppContext) {
        let scratch = tempfile::tempdir().unwrap();
        let first = scratch.path().join("first.tar");
        let second = scratch.path().join("second.tar");
        let output = scratch.path().join("output");
        fixture(&first, &["first.txt"]);
        fixture(&second, &["second.txt"]);
        fs::create_dir(&output).unwrap();
        cx.update(crate::init);
        let (view, cx) = add_browser(cx, |window, cx| {
            let mut browser = Browser::new_without_session(window, cx);
            browser.jobs.runner = Box::new(HoldCompletedJob {
                warning: Some(Warning::AttributeNotStored {
                    path: output.join("first.txt"),
                    name: "Zone.Identifier".into(),
                    reason: "This filesystem does not support streams".into(),
                }),
                ..HoldCompletedJob::default()
            });
            browser.extract_preferences.trash = TrashPolicy::Ask;
            browser.extract_preferences.archive_folder = false;
            browser.extract_preferences.conflicts = OnConflict::Replace;
            browser.begin_desktop(
                crate::DesktopAction::ExtractTo,
                vec![first.clone(), second.clone()],
                window,
                cx,
            );
            browser
        });
        cx.simulate_resize(gpui::size(gpui::px(920.), gpui::px(700.)));
        wait_for_job_state(&view, cx, |browser| browser.extract_dialog.is_some());
        change(&view, cx, |browser, cx| {
            browser.set_destination(output.clone(), cx)
        });
        click_debug(cx, "extract-submit");
        wait_for_job_state(&view, cx, |browser| browser.jobs.shown().is_some());
        assert_eq!(fs::read(output.join("first.txt")).unwrap(), b"\0");
        stop_after_output(&view, cx);
        assert!(cx.debug_bounds("trash-after-extraction").is_none());
        assert!(!view.read_with(cx, |browser, _| browser.standalone_has_next()));
        if cfg!(windows) {
            let modal = view.read_with(cx, |browser, _| browser.modal_focus.clone());
            assert!(cx.update(|window, _| modal.is_focused(window)));
            click_debug(cx, "desktop-job-summary");
            click_debug(cx, "desktop-copy-results");
            let details = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .unwrap();
            let mut rows = details.lines();
            let completed = rows.next().unwrap();
            assert!(
                completed.starts_with("Completed before it could stop"),
                "{completed}"
            );
            assert!(
                completed.contains("Could not preserve Mark of the Web"),
                "{completed}"
            );
            assert!(completed.contains("first.tar"), "{completed}");
            let unstarted = rows.next().unwrap();
            assert!(
                unstarted.starts_with("Unstarted\t") && unstarted.contains("second.tar"),
                "{unstarted}"
            );
            click_debug(cx, "desktop-close-results");
        } else {
            click_debug(cx, "extract-result-close");
        }
        assert!(first.is_file() && second.is_file());
        assert_eq!(fs::read(output.join("first.txt")).unwrap(), b"\0");
        assert!(!output.join("second.txt").exists());
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_apply_changes_defaults_and_escape_discards_the_draft(cx: &mut TestAppContext) {
    use xt_core::{engine::questions::OnConflict, state::ViewMode};

    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("sample.tar");
    fixture(&archive, &["folder/member.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![archive], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| b.tab().unwrap().session().is_some());
    let (send, receive) = std::sync::mpsc::channel();
    change(&view, cx, |b, _| b.state_writer = Some(send));

    let prior_focus = cx.update(|window, cx| window.focused(cx));
    cx.simulate_keystrokes("ctrl-,");
    for _ in 0..3 {
        cx.simulate_keystrokes("tab");
    }
    cx.update(|window, cx| {
        let keystroke = gpui::Keystroke::parse("space").unwrap();
        window.dispatch_event(
            gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |b, _| b.settings_dialog.as_ref().unwrap().default_view),
        ViewMode::List
    );
    let modal = view.read_with(cx, |b, _| b.modal_focus.clone());
    for _ in 0..35 {
        cx.simulate_keystrokes("tab");
        assert!(cx.update(|window, cx| modal.contains_focused(window, cx)));
    }
    assert_eq!(view.read_with(cx, |b, _| b.default_view), ViewMode::Details);
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("settings-dialog").is_none());
    assert_eq!(cx.update(|window, cx| window.focused(cx)), prior_focus);
    assert!(receive.try_recv().is_err());

    cx.simulate_keystrokes("alt-l end enter");
    click_debug(cx, "Default archive view-List");
    click_debug(cx, "settings-reopen");
    click_debug(cx, "settings-column-size");
    click_debug(cx, "If a file already exists-Skip");
    click_debug(cx, "settings-archive-folder");
    click_debug(cx, "settings-strip-folder");
    click_debug(cx, "settings-show-destination");
    click_debug(cx, "Temporary copy per opened member-128 MiB");
    click_debug(cx, "Temporary copies per drag-64 MiB");
    click_debug(cx, "settings-keyring");
    click_debug(cx, "settings-apply");
    assert!(cx.debug_bounds("settings-dialog").is_none());
    assert!(cx.debug_bounds("archive-compact-list").is_some());
    let saved = receive.try_recv().unwrap();
    assert_eq!(saved.session.tabs.len(), 1);
    assert!(saved.settings.hidden_columns[2]);
    assert_eq!(saved.settings.extract.conflicts, OnConflict::Skip);
    assert!(!saved.settings.extract.archive_folder);
    assert!(saved.settings.extract.strip_top_directory);
    assert!(!saved.settings.extract.open_when_done);
    assert_eq!(saved.settings.temp.open_mib, 128);
    assert_eq!(saved.settings.temp.drag_mib, 64);
    // A disabled control preserves the saved preference.
    assert_eq!(
        saved.settings.use_keyring,
        if crate::keyring::UNAVAILABLE.is_some() {
            xt_core::state::Settings::default().use_keyring
        } else {
            !xt_core::state::Settings::default().use_keyring
        }
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_removed_archive_cannot_open_a_stale_member_and_the_browser_recovers(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().unwrap();
    // Tabs hold resolved paths, and macOS reaches its temporary folder through a link.
    let folder = scratch.path().canonicalize().unwrap();
    let archive = folder.join("removed.tar");
    let good = folder.join("valid.tar");
    fixture(&archive, &["member.txt"]);
    fixture(&good, &["other.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![archive.clone()], window, cx)
    });
    wait_for_job_state(&view, cx, |b| b.tab().unwrap().session().is_some());
    let id = view.read_with(cx, |b, _| b.tab().unwrap().view.rows[0].id);
    change(&view, cx, |b, cx| {
        b.select_row(id, Modifiers::default(), cx)
    });
    fs::remove_file(&archive).unwrap();

    cx.simulate_keystrokes("f3");
    wait_for_job_state(&view, cx, |b| {
        b.notice
            .as_deref()
            .is_some_and(|notice| notice.contains("no longer exists"))
    });
    change(&view, cx, |b, cx| b.open(good.clone(), cx));
    wait_for_job_state(&view, cx, |b| {
        b.tab()
            .is_some_and(|tab| tab.session().is_some() && tab.path == good)
    });
    assert_eq!(
        view.read_with(cx, |b, _| b.tab().unwrap().view.rows[0].name.clone()),
        "other.txt"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn cancelled_preparation_cannot_launch_and_releases_a_late_reservation(cx: &mut TestAppContext) {
    use xt_core::{
        browse::ArchiveSession,
        engine::cancel::{self, CancelToken},
        extraction::ExtractOptions,
    };

    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("pending.tar");
    fixture(&archive, &["member.txt"]);
    let source = ArchiveSession::open(&archive).unwrap();
    let destination = scratch.path().join("pending");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![], window, cx));
    // Cancel before the foreground callback can submit the prepared job.
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            browser.prepare_extraction(
                window,
                cx,
                move || {
                    // Reproduce a reservation already past its last cancellation
                    // check. Returning it late must not submit the job.
                    cancel::scope(&CancelToken::new(), || {
                        ExtractOptions::here(&source)
                            .plan(&source)
                            .unwrap()
                            .prepare_reserved()
                            .map_err(|error| error.to_string())
                    })
                },
                |_, _, _, _| panic!("a cancelled preparation reached the job runner"),
            );
            browser.dismiss_modal(window, cx);
            assert!(browser.stopping_extraction_preparation());
        })
    });
    wait_for_job_state(&view, cx, |b| b.extract_preparation.is_none());
    assert!(!destination.exists());
    assert!(view.read_with(cx, |b, _| {
        b.jobs.cards.is_empty() && b.notice.as_deref() == Some("Extraction preparation cancelled.")
    }));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn test_archive_reports_real_zip_damage_and_copies_filtered_rows(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{Sink, archive::Format, job::Status, progress::Progress},
        integrity::{Damage, ResultKind},
    };
    let dir = tempfile::tempdir().unwrap();
    let clean = dir.path().join("Clean.zip");
    let damaged = dir.path().join("Damaged.zip");
    let good = b"first extraction payload";
    let broken = b"second payload for checksum corruption";
    let sources = [
        (good.as_slice(), "first.txt"),
        (broken.as_slice(), "second.txt"),
    ]
    .map(|(data, name)| {
        let disk = dir.path().join(name);
        fs::write(&disk, data).unwrap();
        (disk, name.into())
    });
    Format::Zip
        .create(
            Sink::File(&clean),
            Some(0),
            sources,
            false,
            &Progress::default(),
        )
        .unwrap();
    let mut bytes = fs::read(&clean).unwrap();
    let start = bytes
        .windows(broken.len())
        .position(|window| window == broken)
        .unwrap();
    bytes[start + 2] ^= 0x10;
    fs::write(&damaged, bytes).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![clean.clone(), damaged.clone()], window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |browser| {
        browser.tabs.iter().all(|tab| tab.session().is_some())
    });
    let (clean_id, bad_id) =
        view.read_with(cx, |browser, _| (browser.tabs[0].id, browser.tabs[1].id));
    change(&view, cx, |browser, cx| browser.set_active(clean_id, cx));
    cx.simulate_keystrokes("alt-enter");
    assert_eq!(
        cx.debug_bounds("archive-info-dialog").unwrap().size,
        gpui::size(gpui::px(820.), gpui::px(640.))
    );
    assert!(cx.debug_bounds("info-items").is_some() && cx.debug_bounds("info-comment").is_none());
    view.read_with(cx, |browser, _| {
        let info = &browser.tab().unwrap().session().unwrap().info;
        assert_eq!(info.entries, 2);
        assert_eq!(info.unpacked_size, (good.len() + broken.len()) as u64);
        assert_eq!(info.archive_size, fs::metadata(&clean).unwrap().len());
    });
    click_debug(cx, "info-tab-tests");
    click_debug(cx, "info-test-again");
    wait_for_job_state(&view, cx, |browser| {
        browser.tab().unwrap().test_report.is_some()
    });
    view.read_with(cx, |browser, _| {
        let report = browser.tab().unwrap().test_report.as_ref().unwrap();
        assert_eq!(report.status, Status::Succeeded);
        assert_eq!(report.headline(), "All 2 items OK");
        assert_eq!(report.rows.len(), 1, "xc has no per-member success rows");
    });
    click_debug(cx, "job-test-results");
    assert!(cx.debug_bounds("info-test-results").is_some());
    cx.simulate_keystrokes("escape");
    change(&view, cx, |browser, cx| browser.set_active(bad_id, cx));
    cx.simulate_keystrokes("alt-t");
    wait_for_job_state(&view, cx, |browser| {
        browser.tab().unwrap().test_report.is_some()
    });
    let (first, second) = view.read_with(cx, |browser, _| {
        let tab = browser.tab().unwrap();
        let report = tab.test_report.as_ref().unwrap();
        assert_eq!(report.status, Status::Failed, "{report:?}");
        assert_eq!(report.checked, 1);
        let row = report
            .rows
            .iter()
            .find(|row| row.kind == ResultKind::Error)
            .unwrap();
        assert_eq!(
            row.member.as_deref(),
            Some(Path::new("second.txt")),
            "{report:?}"
        );
        assert_eq!(row.size, Some(broken.len() as u64));
        assert!(row.detail.to_ascii_lowercase().contains("crc"), "{row:?}");
        let first = tab
            .view
            .rows
            .iter()
            .find(|row| row.name == "first.txt")
            .unwrap();
        let second = tab
            .view
            .rows
            .iter()
            .find(|row| row.name == "second.txt")
            .unwrap();
        assert_eq!(report.damage(first.entry.unwrap()), None);
        assert_eq!(report.damage(second.entry.unwrap()), Some(Damage::Crc));
        assert_eq!(
            browser.tabs[0].test_report.as_ref().unwrap().status,
            Status::Succeeded
        );
        (first.id, second.id)
    });
    click_debug(cx, "job-test-results");
    assert!(cx.debug_bounds("info-result-row-1").is_some());
    click_debug(cx, "info-copy-report");
    let all = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert!(all.contains("Summary\tArchive") && all.contains("Error\tsecond.txt"));
    click_debug(cx, "info-test-filter");
    assert!(cx.debug_bounds("info-result-row-0").is_some());
    assert!(cx.debug_bounds("info-result-row-1").is_none());
    click_debug(cx, "info-copy-report");
    let filtered = cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap();
    assert!(!filtered.contains("Summary\tArchive") && filtered.contains("Error\tsecond.txt"));
    cx.simulate_keystrokes("escape");
    for (id, expected) in [(first, false), (second, true)] {
        change(&view, cx, |browser, cx| {
            browser.select_row(id, Modifiers::default(), cx)
        });
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("detail-integrity").is_some(), expected);
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn archive_checksums_copy_compare_and_accept_a_dropped_reference(cx: &mut TestAppContext) {
    use crate::info_ui::HashState;
    use xt_core::checksums::{Algorithm, Comparison};

    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Archive Info.tar");
    let reference = dir.path().join("Archive Info.tar.sha256");
    fixture(&archive, &["entry.txt"]);
    #[cfg(not(windows))]
    let external = std::process::Command::new("sha256sum")
        .arg(&archive)
        .output()
        .unwrap();
    #[cfg(windows)]
    let external = std::process::Command::new("certutil")
        .arg("-hashfile")
        .arg(&archive)
        .arg("SHA256")
        .output()
        .unwrap();
    assert!(external.status.success());
    let external = String::from_utf8_lossy(&external.stdout);
    let expected = external
        .split_whitespace()
        .find(|word| word.len() == 64 && word.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .unwrap()
        .to_ascii_lowercase();
    fs::write(&reference, format!("{expected}  Archive Info.tar\n")).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![archive], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |browser| {
        browser.tab().and_then(|tab| tab.session()).is_some()
    });
    cx.simulate_keystrokes("alt-enter");
    click_debug(cx, "info-tab-checksums");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .info_dialog
            .as_ref()
            .is_some_and(|dialog| match &dialog.hashes {
                HashState::Ready(_) => true,
                HashState::Failed(error) => panic!("{error}"),
                _ => false,
            })
    });
    click_debug(cx, "checksum-copy-sha256");
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some(expected.as_str())
    );
    click_debug(cx, "checksum-reference");
    cx.simulate_input(&"0".repeat(64));
    let comparison = |browser: &Browser| {
        let dialog = browser.info_dialog.as_ref().unwrap();
        let HashState::Ready(hashes) = &dialog.hashes else {
            panic!("No hashes")
        };
        hashes.compare(&dialog.reference_value, dialog.reference_kind)
    };
    assert_eq!(
        view.read_with(cx, |browser, _| comparison(browser)),
        Comparison::Mismatch
    );
    assert!(cx.debug_bounds("checksum-comparison").is_some());
    let position = cx.debug_bounds("checksum-reference").unwrap().center();
    cx.simulate_event(gpui::FileDropEvent::Entered {
        position,
        paths: gpui::ExternalPaths([reference].into_iter().collect()),
    });
    cx.simulate_event(gpui::FileDropEvent::Submit { position });
    wait_for_job_state(&view, cx, |browser| {
        if let Some(error) = &browser.info_dialog.as_ref().unwrap().reference_error {
            panic!("{error}");
        }
        comparison(browser) == Comparison::Match(Algorithm::Sha256)
    });
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("archive-info-dialog").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
fn convert_menu_protects_the_source_and_shows_engine_limitations(cx: &mut TestAppContext) {
    use xt_core::engine::{
        archive::Format,
        job::{Limitation, Outcome, Status},
    };

    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Source.tar");
    fixture(&archive, &["nested/entry.txt", "another.txt"]);
    let source_bytes = fs::read(&archive).unwrap();
    let default = dir.path().join("Source.zip");
    fs::hard_link(&archive, &default).unwrap();
    let output = dir.path().join(test_path_name(b"converted-\xff.zip"));
    fs::write(&output, b"previous target").unwrap();

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![archive.clone()], window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| b.tab().and_then(|t| t.session()).is_some());
    cx.simulate_keystrokes("alt-c end enter");
    wait_for_job_state(&view, cx, |b| {
        b.convert_dialog.as_ref().is_some_and(|d| !d.loading)
    });
    assert_eq!(
        cx.debug_bounds("convert-dialog").unwrap().size,
        gpui::size(gpui::px(640.), gpui::px(400.))
    );
    click_debug(cx, "convert-submit");
    wait_for_job_state(&view, cx, |b| {
        b.convert_dialog.as_ref().is_some_and(|d| d.error.is_some())
    });
    assert!(cx.debug_bounds("convert-overwrite").is_none());
    assert_eq!(fs::read(&archive).unwrap(), source_bytes);
    assert!(view.read_with(cx, |b, _| b.jobs.cards.is_empty()));

    click_debug(cx, "convert-level-Fast");
    click_debug(cx, "convert-browse");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|initial| {
        assert_eq!(
            fs::canonicalize(initial).unwrap(),
            fs::canonicalize(dir.path()).unwrap()
        );
        Some(output.clone())
    });
    wait_for_job_state(&view, cx, |b| {
        b.convert_dialog
            .as_ref()
            .is_some_and(|d| !d.busy && d.path == output)
    });
    click_debug(cx, "convert-submit");
    wait_for_job_state(&view, cx, |b| {
        b.convert_dialog.as_ref().is_some_and(|d| d.confirm)
    });
    click_debug(cx, "convert-cancel");
    assert_eq!(fs::read(&output).unwrap(), b"previous target");
    assert!(view.read_with(cx, |b, _| b.jobs.cards.is_empty()));
    click_debug(cx, "convert-submit");
    wait_for_job_state(&view, cx, |b| {
        b.convert_dialog.as_ref().is_some_and(|d| d.confirm)
    });
    click_debug(cx, "convert-replace");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.status().is_some())
    });
    view.read_with(cx, |b, _| {
        let result = b.jobs.shown().unwrap().view.result.as_ref().unwrap();
        assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
        assert!(matches!(
            result.outcome,
            Some(Outcome::Converted {
                format: Format::Zip,
                ..
            })
        ));
        assert!(
            result
                .limitations
                .iter()
                .any(|limit| matches!(limit, Limitation::NotStored { .. }))
        );
    });
    assert!(cx.debug_bounds("convert-job-limitations").is_some());
    assert_eq!(fs::read(&archive).unwrap(), source_bytes);
    let output = fs::canonicalize(output).unwrap();
    click_debug(cx, "job-open-converted");
    wait_for_job_state(&view, cx, |b| {
        b.tab()
            .is_some_and(|t| t.path == output && t.session().is_some())
    });
    assert_eq!(view.read_with(cx, |b, _| b.tabs.len()), 2);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn add_tabs_keep_unsupported_fields_inert_and_round_trip_profiles(cx: &mut TestAppContext) {
    use xt_core::{
        compression::CompressionPreset,
        engine::{
            archive::Format,
            job::{Outcome, Status},
        },
        profiles,
    };
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("member.txt");
    let profile_file = tmp.path().join("profiles.toml");
    fs::write(&source, b"payload").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(Vec::new(), window, cx);
        browser.test_profiles = Some(profile_file.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    for second_launch in [false, true] {
        cx.simulate_keystrokes("alt-a");
        cx.simulate_path_prompt_response(|_| Some(vec![source.clone()]));
        wait_for_job_state(&view, cx, |b| {
            b.create_dialog
                .as_ref()
                .is_some_and(|d| d.profile_select.is_some() && !d.picking)
        });
        assert_eq!(
            view.read_with(cx, |b, _| b.create_dialog.as_ref().unwrap().profiles.len()),
            if second_launch { 4 } else { 3 }
        );
        click_debug(cx, "create-profile");
        click_debug(
            cx,
            if second_launch {
                "mkit-select-option-3"
            } else {
                "mkit-select-option-2"
            },
        );
        view.read_with(cx, |b, _| {
            let d = b.create_dialog.as_ref().unwrap();
            assert_eq!(d.format, Format::SevenZip);
            assert_eq!(
                d.preset,
                if second_launch {
                    CompressionPreset::Fast
                } else {
                    CompressionPreset::Ultra
                }
            );
            assert_eq!(d.verify_after, !second_launch);
            assert!(!d.trash_originals);
        });
        if second_launch {
            break;
        }
        click_debug(cx, "create-level-Fast");
        click_debug(cx, "create-test-after");
        click_debug(cx, "create-tab-advanced");
        assert!(cx.debug_bounds("create-advanced").is_some());
        click_debug(cx, "create-par2");
        click_debug(cx, "create-tab-encryption");
        assert!(cx.debug_bounds("create-strength").is_some());
        click_debug(cx, "create-password");
        cx.simulate_input("not accepted");
        click_debug(cx, "create-encrypt-names");
        click_debug(cx, "create-tab-comment");
        assert!(cx.debug_bounds("create-comment-text").is_some());
        click_debug(cx, "create-comment-load");
        assert!(!cx.did_prompt_for_paths());
        click_debug(cx, "create-save-profile");
        assert!(cx.debug_bounds("create-profile-dialog").is_some());
        click_debug(cx, "create-profile-name");
        cx.simulate_input("Research backup");
        click_debug(cx, "profile-save");
        wait_for_job_state(&view, cx, |b| {
            b.create_dialog
                .as_ref()
                .is_some_and(|d| d.naming.is_none() && d.profiles.len() == 4)
        });
        let saved = profiles::load(&profile_file).unwrap();
        assert_eq!(saved[3].name, "Research backup");
        assert_eq!(saved[3].level, CompressionPreset::Fast);
        assert!(!saved[3].verify && !saved[3].offer_trash);
        cx.simulate_keystrokes("escape");
        assert!(cx.debug_bounds("create-dialog").is_none());
    }
    click_debug(cx, "create-tab-comment");
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.status().is_some())
    });
    view.read_with(cx, |b, _| {
        let result = b.jobs.shown().unwrap().view.result.as_ref().unwrap();
        assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
        assert!(matches!(
            result.outcome,
            Some(Outcome::Created {
                format: Format::SevenZip
            })
        ));
        assert_eq!(b.jobs.cards.len(), 1);
    });
    assert_eq!(fs::read(&source).unwrap(), b"payload");
    assert!(tmp.path().join("member.txt.7z").is_file());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn add_can_create_and_verify_a_new_split_zip(cx: &mut TestAppContext) {
    use xt_core::engine::{browse::volumes, job::Status};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("日本語.txt");
    let bytes = vec![b'x'; (1 << 20) + 32];
    fs::write(&source, &bytes).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(Vec::new(), window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            browser.open_create_dialog(vec![source.clone()], window, cx)
        })
    });
    wait_for_job_state(&view, cx, |b| {
        b.create_dialog.as_ref().is_some_and(|d| d.can_create())
    });
    let whole = view.read_with(cx, |b, _| b.create_dialog.as_ref().unwrap().path.clone());
    click_debug(cx, "create-level-Store");
    click_debug(cx, "create-volume-select");
    click_debug(cx, "mkit-select-option-3");
    click_debug(cx, "create-volume-custom");
    cx.simulate_input("1");
    click_debug(cx, "create-trash-sources");
    assert!(!view.read_with(cx, |b, _| b.create_dialog.as_ref().unwrap().trash_originals));
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|card| card.id.0 == 2 && card.view.status() == Some(Status::Succeeded))
    });
    assert!(cx.debug_bounds("trash-after-verification").is_none());
    assert!(!whole.exists());
    assert_eq!(
        fs::metadata(volumes::piece_name(&whole, 1)).unwrap().len(),
        1 << 20
    );
    assert!(volumes::piece_name(&whole, 2).is_file());
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_saved_zip_method_sets_the_actual_encoding_without_saved_paths(cx: &mut TestAppContext) {
    use xt_core::{compression::CompressionPreset, engine::job::Status, profiles};
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("private-source.txt");
    let profile_file = tmp.path().join("profiles.toml");
    fs::write(&source, b"compressible data".repeat(100)).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(Vec::new(), window, cx);
        browser.test_profiles = Some(profile_file.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.simulate_keystrokes("alt-a");
    cx.simulate_path_prompt_response(|_| Some(vec![source.clone()]));
    wait_for_job_state(&view, cx, |b| {
        b.create_dialog
            .as_ref()
            .is_some_and(|d| d.profile_select.is_some())
    });
    click_debug(cx, "create-tab-advanced");
    click_debug(cx, "create-method-store");
    view.read_with(cx, |b, _| {
        let d = b.create_dialog.as_ref().unwrap();
        assert_eq!(d.preset, CompressionPreset::Store);
        assert_eq!(d.tuning.method.as_deref(), Some("store"));
    });
    click_debug(cx, "create-save-profile");
    click_debug(cx, "create-profile-name");
    cx.simulate_input("Stored ZIP");
    click_debug(cx, "profile-save");
    wait_for_job_state(&view, cx, |b| {
        b.create_dialog.as_ref().is_some_and(|d| d.naming.is_none())
    });
    let saved = profiles::load(&profile_file).unwrap();
    assert_eq!(
        saved.last().unwrap().tuning.method.as_deref(),
        Some("store")
    );
    let toml = fs::read_to_string(&profile_file).unwrap();
    assert!(
        !toml.contains("private-source")
            && !toml.contains("password")
            && !toml.contains("overwrite")
    );
    click_debug(cx, "create-method-deflate");
    click_debug(cx, "create-tab-general");
    click_debug(cx, "create-profile");
    click_debug(cx, "mkit-select-option-3");
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.status().is_some())
    });
    view.read_with(cx, |b, _| {
        assert_eq!(
            b.jobs.shown().unwrap().view.status(),
            Some(Status::Succeeded)
        )
    });
    let zip = fs::read(tmp.path().join("private-source.txt.zip")).unwrap();
    // The local header identifies the compressor actually used.
    assert_eq!(&zip[..4], b"PK\x03\x04");
    assert_eq!(u16::from_le_bytes([zip[8], zip[9]]), 0);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn saved_xz_presets_restore_dictionary_and_thread_choices(cx: &mut TestAppContext) {
    use xt_core::{compression::CompressionPreset, engine::job::Status, profiles};
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("member.txt");
    let profile_file = dir.path().join("profiles.toml");
    fs::write(&source, b"compressible data".repeat(100)).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(Vec::new(), window, cx);
        browser.test_profiles = Some(profile_file.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.simulate_keystrokes("alt-a");
    cx.simulate_path_prompt_response(|_| Some(vec![source.clone()]));
    let loaded = |b: &Browser| {
        b.create_dialog
            .as_ref()
            .is_some_and(|d| d.profile_select.is_some() && d.can_create())
    };
    wait_for_job_state(&view, cx, loaded);
    click_debug(cx, "create-format-tar.xz");
    click_debug(cx, "create-level-Maximum");
    click_debug(cx, "create-tab-advanced");
    click_debug(cx, "create-dictionary-1.0 MB");
    click_debug(cx, "create-threads-2");
    let save = |cx: &mut VisualTestContext, name: &'static str| {
        click_debug(cx, "create-save-profile");
        click_debug(cx, "create-profile-name");
        cx.simulate_input(name);
        click_debug(cx, "profile-save");
        wait_for_job_state(&view, cx, |b| {
            b.create_dialog.as_ref().is_some_and(|d| d.naming.is_none())
        });
    };
    save(cx, "Small dictionary");
    click_debug(cx, "create-dictionary-Auto");
    click_debug(cx, "create-threads-2");
    click_debug(cx, "create-dictionary-1.0 MB");
    save(cx, "Two threads");
    let saved = profiles::load(&profile_file).unwrap();
    assert_eq!(saved[3].level, CompressionPreset::Maximum);
    assert_eq!(saved[3].tuning.dictionary_bytes, Some(1 << 20));
    assert_eq!(saved[3].tuning.threads, None);
    assert_eq!(saved[4].tuning.dictionary_bytes, None);
    assert_eq!(saved[4].tuning.threads, Some(2));

    click_debug(cx, "create-cancel");
    cx.simulate_keystrokes("alt-a");
    cx.simulate_path_prompt_response(|_| Some(vec![source.clone()]));
    wait_for_job_state(&view, cx, loaded);
    click_debug(cx, "create-profile");
    click_debug(cx, "mkit-select-option-4");
    view.read_with(cx, |b, _| {
        let d = b.create_dialog.as_ref().unwrap();
        assert_eq!(d.preset, CompressionPreset::Maximum);
        assert_eq!(d.tuning, saved[4].tuning);
    });
    click_debug(cx, "create-profile");
    click_debug(cx, "mkit-select-option-3");
    view.read_with(cx, |b, _| {
        let d = b.create_dialog.as_ref().unwrap();
        assert_eq!(d.tuning, saved[3].tuning);
    });
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|card| card.id.0 == 2 && card.view.status() == Some(Status::Succeeded))
    });
    assert!(dir.path().join("member.txt.tar.xz").is_file());
    assert_eq!(fs::read(source).unwrap(), b"compressible data".repeat(100));
}

#[cfg(debug_assertions)]
#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
fn add_archive_choosers_preserve_raw_paths_and_require_overwrite(cx: &mut TestAppContext) {
    use xt_core::{
        compression::CompressionPreset,
        engine::{
            archive::Format,
            codec::Filter,
            job::{Engine, Request, Status, Test},
        },
        job_history::JobHistory,
    };
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Input file.txt");
    fs::write(&source, b"payload").unwrap();
    let output = dir.path().join(test_path_name(b"result-\xff.tar.gz"));
    fs::write(&output, b"keep until confirmed").unwrap();
    let records = dir.path().join("records");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(Vec::new(), window, cx);
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.simulate_keystrokes("alt-a");
    assert!(cx.did_prompt_for_paths());
    assert_eq!(
        cx.debug_bounds("create-dialog").unwrap().size,
        gpui::size(gpui::px(880.), gpui::px(720.))
    );
    assert!(cx.debug_bounds("create-test-after").is_some());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && options.multiple);
        Some(vec![source.clone()])
    });
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| !d.loading_formats && d.summary.is_some())
    });
    view.read_with(cx, |browser, _| {
        let d = browser.create_dialog.as_ref().unwrap();
        assert_eq!(d.path, dir.path().join("Input file.txt.zip"));
        assert_eq!(d.summary.unwrap().bytes, 7);
    });
    click_debug(cx, "create-test-after");
    click_debug(cx, "create-format-tar.bz2");
    click_debug(cx, "create-level-Store");
    assert_eq!(
        view.read_with(cx, |browser, _| browser
            .create_dialog
            .as_ref()
            .unwrap()
            .preset),
        CompressionPreset::Normal
    );
    click_debug(cx, "create-format-tar.gz");
    click_debug(cx, "create-level-Fast");
    click_debug(cx, "create-browse");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|initial| {
        assert_eq!(initial, dir.path());
        Some(output.clone())
    });
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| !d.picking && d.path == output)
    });
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| d.confirm.is_some())
    });
    click_debug(cx, "create-overwrite-no");
    assert_eq!(fs::read(&output).unwrap(), b"keep until confirmed");
    assert!(view.read_with(cx, |browser, _| browser.jobs.cards.is_empty()));
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| d.confirm.is_some())
    });
    click_debug(cx, "create-overwrite-yes");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .shown()
            .is_some_and(|card| card.view.status().is_some())
    });
    assert_eq!(
        view.read_with(cx, |browser, _| browser.jobs.shown().unwrap().view.status()),
        Some(Status::Succeeded)
    );
    assert_eq!(
        Engine::default()
            .run(Request::Test(Test {
                archive: output.clone()
            }))
            .status,
        Status::Succeeded
    );
    assert_eq!(fs::read(&source).unwrap(), b"payload");
    let saved = || {
        fs::read_dir(&records)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
    };
    wait_for_job_state(&view, cx, |_| saved().is_some());
    let record = JobHistory::read(&saved().unwrap()).unwrap();
    let Request::Create(request) = record.request else {
        panic!("expected Create")
    };
    assert_eq!(request.archive, output);
    assert_eq!(request.sources, [source]);
    assert_eq!(request.format, Some(Format::Tar(Filter::Gzip)));
    assert_eq!(request.level, Some(3));
    assert!(request.overwrite);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn verification_failure_after_create_never_offers_trash(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            Result,
            job::{JobId, Request, Status},
            questions::{Answer, QuestionId},
        },
        job_history::JobHistory,
        jobs::{JobRunner, JobUpdate, XcRunner},
    };

    #[derive(Default)]
    struct TruncateAfterCreate {
        runner: XcRunner,
    }

    impl JobRunner for TruncateAfterCreate {
        fn start(&mut self, request: Request) -> Result<JobId> {
            if let Request::Test(test) = &request {
                let bytes = fs::read(&test.archive)?;
                assert!(
                    bytes.starts_with(b"PK") && bytes.len() > 32,
                    "Create did not publish a ZIP"
                );
                fs::OpenOptions::new()
                    .write(true)
                    .open(&test.archive)?
                    .set_len(8)?;
            }
            self.runner.start(request)
        }

        fn drain(&mut self, id: JobId) -> Vec<JobUpdate> {
            self.runner.drain(id)
        }

        fn answer(&mut self, id: JobId, question: QuestionId, answer: Answer) -> Result<()> {
            self.runner.answer(id, question, answer)
        }

        fn cancel(&mut self, id: JobId) -> Result<()> {
            self.runner.cancel(id)
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("original.txt");
    let archive = dir.path().join("original.txt.zip");
    let records = dir.path().join("records");
    let original = b"preserve me";
    fs::write(&source, original).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(Vec::new(), window, cx);
        browser.jobs.runner = Box::new(TruncateAfterCreate::default());
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            browser.open_create_dialog(vec![source.clone()], window, cx)
        })
    });
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| d.can_create() && d.verify_after)
    });
    click_debug(cx, "create-trash-sources");
    assert!(view.read_with(cx, |browser, _| {
        browser.create_dialog.as_ref().unwrap().trash_originals
    }));
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .shown()
            .is_some_and(|card| card.view.status() == Some(Status::Failed))
    });
    assert!(cx.debug_bounds("trash-after-verification").is_none());
    assert!(cx.debug_bounds("extract-result-error").is_some());
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::metadata(&archive).unwrap().len(), 8);
    let saved = || {
        fs::read_dir(&records)
            .unwrap_or_else(|_| panic!("missing records directory"))
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect::<Vec<_>>()
    };
    wait_for_job_state(&view, cx, |_| saved().len() == 2);
    let records: Vec<_> = saved()
        .into_iter()
        .map(|path| JobHistory::read(&path).unwrap())
        .collect();
    assert!(records.iter().any(
        |entry| matches!(&entry.request, Request::Create(r) if r.archive == archive)
            && entry.result.status == Status::Succeeded
    ));
    assert!(records.iter().any(
        |entry| matches!(&entry.request, Request::Test(r) if r.archive == archive)
            && entry.result.status == Status::Failed
    ));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn successful_create_verification_offers_to_move_originals(cx: &mut TestAppContext) {
    use xt_core::engine::job::Status;
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("Original folder");
    let child = source.join("document.txt");
    fs::create_dir(&source).unwrap();
    fs::write(&child, b"sample").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(Vec::new(), window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            browser.open_create_dialog(vec![source.clone()], window, cx)
        })
    });
    wait_for_job_state(&view, cx, |browser| {
        browser
            .create_dialog
            .as_ref()
            .is_some_and(|d| d.can_create() && d.verify_after)
    });
    click_debug(cx, "create-test-after");
    click_debug(cx, "create-trash-sources");
    assert!(!view.read_with(cx, |browser, _| {
        browser.create_dialog.as_ref().unwrap().trash_originals
    }));
    click_debug(cx, "create-test-after");
    click_debug(cx, "create-trash-sources");
    click_debug(cx, "create-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .shown()
            .is_some_and(|card| card.id.0 == 2 && card.view.status() == Some(Status::Succeeded))
    });
    assert!(cx.debug_bounds("trash-after-verification").is_some());
    assert_eq!(fs::read(&child).unwrap(), b"sample");
    click_debug(cx, "trash-keep-originals");
    assert!(cx.debug_bounds("trash-after-verification").is_none());
    assert_eq!(fs::read(&child).unwrap(), b"sample");
}

#[cfg(debug_assertions)]
#[gpui::test]
fn dropping_plain_files_into_an_empty_window_opens_add(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("notes.txt");
    fs::write(&path, b"sample").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(Vec::new(), window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    let position = cx.debug_bounds("archive-tabs").unwrap().center();
    cx.simulate_event(gpui::FileDropEvent::Entered {
        position,
        paths: gpui::ExternalPaths([path.clone()].into_iter().collect()),
    });
    cx.simulate_event(gpui::FileDropEvent::Submit { position });
    cx.run_until_parked();
    assert!(view.read_with(cx, |browser, _| {
        browser.tabs.is_empty()
            && browser
                .create_dialog
                .as_ref()
                .is_some_and(|d| d.sources == [path])
    }));
    cx.simulate_keystrokes("escape");
    assert!(cx.debug_bounds("create-dialog").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn extract_to_chooses_a_destination_and_resolves_a_real_conflict(cx: &mut TestAppContext) {
    use xt_core::engine::job::Status;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Photos.tar");
    let output = dir.path().join("chosen");
    fs::create_dir_all(output.join("root")).unwrap();
    fs::write(output.join("root/one.txt"), "old").unwrap();
    fs::write(output.join("root/two.txt"), "old").unwrap();
    let mut archive = tar::Builder::new(fs::File::create(&path).unwrap());
    for (name, bytes) in [
        ("root/one.txt", &b"\0"[..]),
        ("root/unused.txt", &b"archive payload"[..]),
    ] {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o644);
        archive.append_data(&mut header, name, bytes).unwrap();
    }
    let mut link = tar::Header::new_gnu();
    link.set_entry_type(tar::EntryType::Link);
    link.set_mode(0o644);
    link.set_size(0);
    archive
        .append_link(&mut link, "root/two.txt", "root/unused.txt")
        .unwrap();
    archive.into_inner().unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![path], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    let (root, one, two) = view.read_with(cx, |browser, _| {
        let session = browser.tab().unwrap().session().unwrap();
        (
            session.lookup("root").unwrap(),
            session.lookup("root/one.txt").unwrap(),
            session.lookup("root/two.txt").unwrap(),
        )
    });
    change(&view, cx, |browser, cx| browser.navigate(root, cx));
    change(&view, cx, |browser, cx| {
        browser.select_row(one, Modifiers::default(), cx);
        browser.select_row(
            two,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
            cx,
        );
    });

    cx.simulate_keystrokes("alt-e");
    assert_eq!(
        cx.debug_bounds("extract-dialog").unwrap().size,
        gpui::size(gpui::px(880.), gpui::px(660.))
    );
    view.read_with(cx, |browser, _| {
        let d = browser.extract_dialog.as_ref().unwrap();
        assert!(d.selected && d.selected_count == 2);
    });
    cx.simulate_keystrokes("ctrl-w tab shift-tab");
    assert_eq!(view.read_with(cx, |browser, _| browser.tabs.len()), 1);
    let modal = view.read_with(cx, |browser, _| browser.modal_focus.clone());
    assert!(cx.update(|window, app| modal.contains_focused(window, app)));

    click_debug(cx, "extract-browse");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![output.clone()])
    });
    cx.run_until_parked();
    click_debug(cx, "extract-archive-folder");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.pending_question.is_some())
    });
    assert!(cx.debug_bounds("extract-conflict-dialog").is_some());
    assert!(cx.debug_bounds("dialog-subtitle").is_some());
    click_debug(cx, "extract-conflict-all");
    click_debug(cx, "conflict-keep-both");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.status().is_some())
    });
    assert_eq!(
        view.read_with(cx, |browser, _| browser.jobs.cards[0].view.status()),
        Some(Status::Succeeded)
    );
    assert_eq!(fs::read(output.join("root/one.txt")).unwrap(), b"old");
    assert_eq!(fs::read(output.join("root/two.txt")).unwrap(), b"old");
    assert_eq!(fs::read(output.join("root/one (1).txt")).unwrap(), b"\0");
    assert_eq!(
        fs::read(output.join("root/two (1).txt")).unwrap(),
        b"archive payload"
    );
    assert!(!output.join("root/unused.txt").exists());
    assert!(cx.debug_bounds("extract-progress-dialog").is_some());
    click_debug(cx, "extract-result-close");
    assert!(cx.debug_bounds("extract-progress-dialog").is_none());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn extract_to_offers_trash_only_after_a_complete_extraction(cx: &mut TestAppContext) {
    use xt_core::{engine::job::Status, trash::TrashPolicy};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Source.tar");
    fixture(&path, &["sample.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![path.clone()], window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-e");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .extract_dialog
            .as_ref()
            .is_some_and(|dialog| dialog.roots.iter().any(|root| root.space.is_some()))
    });
    assert!(cx.debug_bounds("extract-root-space").is_some());
    click_debug(cx, "mkit-select-trigger");
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        view.read_with(cx, |browser, _| browser
            .extract_dialog
            .as_ref()
            .unwrap()
            .preferences
            .trash),
        TrashPolicy::Ask
    );
    click_debug(cx, "extract-archive-folder");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.status().is_some())
    });
    assert!(cx.debug_bounds("trash-after-extraction").is_some());
    assert!(path.is_file());
    click_debug(cx, "trash-keep");
    assert!(cx.debug_bounds("extract-progress-dialog").is_some());
    assert!(path.is_file());
    assert_eq!(fs::read(dir.path().join("sample.txt")).unwrap(), b"\0");
    click_debug(cx, "extract-result-close");

    cx.simulate_keystrokes("alt-e");
    assert_eq!(
        view.read_with(cx, |browser, _| browser
            .extract_dialog
            .as_ref()
            .unwrap()
            .preferences
            .trash),
        TrashPolicy::Ask
    );
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.pending_question.is_some())
    });
    click_debug(cx, "conflict-skip");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.status() == Some(Status::Succeeded))
    });
    assert!(cx.debug_bounds("trash-after-extraction").is_none());
    assert!(path.is_file());
    assert_eq!(
        view.read_with(cx, |browser, _| browser.jobs.cards[0]
            .view
            .result
            .as_ref()
            .unwrap()
            .skipped
            .len()),
        1
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn extract_here_starts_a_real_job_without_a_dialog_or_overwriting_the_wrapper(
    cx: &mut TestAppContext,
) {
    use xt_core::engine::{
        job::{Request, Status},
        questions::OnConflict,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Photos.tar");
    fs::create_dir(dir.path().join("Photos")).unwrap();
    fs::write(dir.path().join("Photos/previous.txt"), "keep").unwrap();
    fixture(&path, &["image.jpg"]);
    cx.update(crate::init);
    let records = dir.path().join("records");
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![path], window, cx);
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    cx.run_until_parked();
    change(&view, cx, |browser, _| {
        browser.extract_preferences.conflicts = OnConflict::Skip
    });
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.status().is_some())
    });
    assert!(cx.debug_bounds("extract-dialog").is_none());
    let record_path = || {
        fs::read_dir(&records)
            .ok()?
            .flatten()
            .find_map(|entry| (entry.path().extension()?.to_str()? == "json").then(|| entry.path()))
    };
    wait_for_job_state(&view, cx, |_| record_path().is_some());
    let record = xt_core::job_history::JobHistory::read(&record_path().unwrap()).unwrap();
    assert!(
        matches!(record.request, Request::Extract(extract) if extract.conflicts == OnConflict::Skip)
    );
    assert_eq!(
        view.read_with(cx, |browser, _| browser.jobs.cards[0].view.status()),
        Some(Status::Succeeded)
    );
    assert_eq!(
        fs::read(dir.path().join("Photos (2)/image.jpg")).unwrap(),
        b"\0"
    );
    assert_eq!(
        fs::read(dir.path().join("Photos/previous.txt")).unwrap(),
        b"keep"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn background_jobs_keep_independent_questions_and_guard_window_close(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            job::{Engine, Open, Request, Status},
            questions::{
                Answer, Conflict, FileKind, FileState, Question, QuestionId, QuestionKind,
                Resolution, Scope,
            },
        },
        jobs::{FakeRunner, FakeScript, FakeStep},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Jobs.tar");
    fixture(&path, &["one.txt"]);
    let result = Engine::new().run(Request::Open(Open {
        archive: path.clone(),
    }));
    assert_eq!(result.status, Status::Succeeded);
    let mut fake = FakeRunner::default();
    let file = FileState {
        kind: FileKind::File,
        size: 1,
        modified: None,
    };
    for index in 1..=2 {
        fake.enqueue(FakeScript {
            steps: vec![FakeStep::Question {
                question: Question {
                    id: QuestionId(index),
                    kind: QuestionKind::Conflict(Conflict {
                        path: format!("item-{index}.txt").into(),
                        existing: file,
                        incoming: file,
                        keep_both_name: format!("item-{index} (1).txt").into(),
                    }),
                },
                accepts: |answer| {
                    matches!(
                        answer,
                        Answer::Conflict {
                            resolution: Resolution::Skip,
                            scope: Scope::Item
                        }
                    )
                },
            }],
            result: result.clone(),
            cancelled: result.clone(),
        });
    }
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![path], window, cx);
        browser.jobs.runner = Box::new(fake);
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .first()
            .is_some_and(|card| card.view.pending_question.is_some())
    });
    click_debug(cx, "conflict-close");
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards.len() == 2
            && browser
                .jobs
                .cards
                .iter()
                .all(|card| card.view.pending_question.is_some())
    });
    assert!(!cx.simulate_close());
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Keep running");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |browser, _| browser.jobs.busy()), 2);
    click_debug(cx, "conflict-next-job");
    click_debug(cx, "conflict-skip");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.status() == Some(Status::Succeeded)
    });
    assert!(view.read_with(cx, |browser, _| {
        browser.jobs.cards[1].view.pending_question.is_some()
    }));
    click_debug(cx, "job-next");
    click_debug(cx, "conflict-skip");
    wait_for_job_state(&view, cx, |browser| browser.jobs.busy() == 0);
}

#[cfg(debug_assertions)]
fn stream_fixture(path: &Path, filter: xt_core::engine::codec::Filter, content: &[u8]) {
    use std::io::Write;
    let mut writer = filter
        .encoder(fs::File::create(path).unwrap(), None)
        .unwrap();
    writer.write_all(content).unwrap();
    writer.finish().unwrap();
}

#[cfg(debug_assertions)]
#[gpui::test]
#[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
fn browser_decompresses_native_stream_path_only_after_overwrite_consent(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            codec::Filter,
            job::{Request, Status},
        },
        job_history::JobHistory,
    };
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join(test_path_name(b"Notes\xff.txt.xz"));
    let output = scratch.path().join(test_path_name(b"Notes\xff.txt"));
    let records = scratch.path().join("records");
    stream_fixture(&input, Filter::Xz, b"unpacked contents");
    fs::write(&output, b"previous").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut b = Browser::new(vec![input.clone()], window, cx);
        b.jobs.test_records = Some(records.clone());
        b
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| b.tab().is_some_and(|t| t.stream().is_some()));
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |b| {
        b.extract_dialog
            .as_ref()
            .is_some_and(|d| d.stream_output_exists)
    });
    assert_eq!(fs::read(&output).unwrap(), b"previous");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |b| {
        b.extract_dialog.as_ref().is_some_and(|d| d.error.is_some())
    });
    assert!(view.read_with(cx, |b, _| b.jobs.cards.is_empty()));
    assert_eq!(fs::read(&output).unwrap(), b"previous");
    click_debug(cx, "stream-replace-output");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.status() == Some(Status::Succeeded))
            && fs::read_dir(&records)
                .unwrap()
                .flatten()
                .any(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
    });
    assert_eq!(fs::read(&output).unwrap(), b"unpacked contents");
    assert!(input.is_file());
    let record = fs::read_dir(records)
        .unwrap()
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    let record = JobHistory::read(&record.path()).unwrap();
    let Request::Decompress(request) = record.request else {
        panic!("expected Decompress");
    };
    assert_eq!(request.input, input);
    assert_eq!(request.output, output);
    assert!(request.overwrite);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn desktop_extract_to_runs_a_mixed_batch_and_pauses_for_stream_collision(cx: &mut TestAppContext) {
    use xt_core::engine::{codec::Filter, job::Status};
    let scratch = tempfile::tempdir().unwrap();
    let first = scratch.path().join("first.txt.gz");
    let middle = scratch.path().join("archive.tar");
    let last = scratch.path().join("last.txt.bz2");
    let output = scratch.path().join("destination");
    fs::create_dir(&output).unwrap();
    fs::write(output.join("last.txt"), b"previous").unwrap();
    stream_fixture(&first, Filter::Gzip, b"first payload");
    fixture(&middle, &["middle.txt"]);
    stream_fixture(&last, Filter::Bzip2, b"last payload");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut b = Browser::new_without_session(window, cx);
        b.extract_preferences.archive_folder = false;
        b.begin_desktop(
            crate::DesktopAction::ExtractTo,
            vec![first, middle, last],
            window,
            cx,
        );
        b
    });
    cx.simulate_resize(gpui::size(gpui::px(920.), gpui::px(700.)));
    wait_for_job_state(&view, cx, |b| b.extract_dialog.is_some());
    change(&view, cx, |b, cx| b.set_destination(output.clone(), cx));
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |b| {
        b.standalone_step().as_deref() == Some("Archive 3 of 3") && b.extract_dialog.is_some()
    });
    assert_eq!(
        fs::read(output.join("first.txt")).unwrap(),
        b"first payload"
    );
    assert_eq!(fs::read(output.join("middle.txt")).unwrap(), b"\0");
    assert_eq!(fs::read(output.join("last.txt")).unwrap(), b"previous");
    #[cfg(windows)]
    assert!(cx.shown_system_notifications().is_empty());
    change(&view, cx, |b, cx| {
        b.set_destination(scratch.path().to_owned(), cx)
    });
    assert!(view.read_with(cx, |b, _| {
        let dialog = b.extract_dialog.as_ref().unwrap();
        dialog.destination == output && !dialog.replace_stream_output
    }));
    click_debug(cx, "stream-replace-output");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |b| {
        b.desktop_flow.is_none() || b.standalone_summary_visible()
    });
    assert_eq!(fs::read(output.join("last.txt")).unwrap(), b"last payload");
    assert_eq!(
        view.read_with(cx, |b, _| b.jobs.cards.last().unwrap().view.status()),
        Some(Status::Succeeded)
    );
    #[cfg(windows)]
    {
        let modal = view.read_with(cx, |browser, _| browser.modal_focus.clone());
        assert!(cx.update(|window, _| modal.is_focused(window)));
        cx.simulate_keystrokes("tab");
        assert!(cx.update(|window, app| {
            modal.contains_focused(window, app) && !modal.is_focused(window)
        }));
        let notices = cx.shown_system_notifications();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].title.as_ref(), "Extract to");
        assert_eq!(notices[0].body.as_ref(), "Completed");
        assert_eq!(notices[0].actions[0].label.as_ref(), "Show batch results");
        cx.deactivate_window();
        assert!(cx.update(|_, app| app.active_window()).is_none());
        cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
            tag: notices[0].tag.clone(),
            action_id: Some(notices[0].actions[0].id.clone()),
        });
        cx.run_until_parked();
        assert!(cx.delivered_system_notifications().is_empty());
        assert!(cx.update(|window, app| app.active_window() == Some(window.window_handle())));
        assert!(view.read_with(cx, |b, _| b.standalone_summary_visible()));
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn desktop_extract_to_previews_and_reserves_one_folder_per_mixed_input(cx: &mut TestAppContext) {
    use xt_core::engine::codec::Filter;

    let scratch = tempfile::tempdir().unwrap();
    let first = scratch.path().join("report.gz");
    let middle = scratch.path().join("report.tar");
    let last = scratch.path().join("last.bz2");
    let output = scratch.path().join("destination");
    fs::create_dir_all(output.join("report")).unwrap();
    fs::write(output.join("report/keep.txt"), b"previous").unwrap();
    stream_fixture(&first, Filter::Gzip, b"gzip payload");
    fixture(&middle, &["middle.txt"]);
    stream_fixture(&last, Filter::Bzip2, b"bzip payload");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new_without_session(window, cx);
        browser.extract_preferences.archive_folder = false;
        browser.begin_desktop(
            crate::DesktopAction::ExtractTo,
            vec![first.clone(), middle.clone(), last.clone()],
            window,
            cx,
        );
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(920.), gpui::px(700.)));
    wait_for_job_state(&view, cx, |b| b.extract_dialog.is_some());
    change(&view, cx, |b, cx| b.set_destination(output.clone(), cx));
    click_debug(cx, "extract-archive-folder");
    let preview = output.join("report (2)/report");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .extract_dialog
            .as_ref()
            .and_then(|dialog| dialog.preview.as_ref())
            == Some(&preview)
    });
    assert!(!output.join("report (2)").exists());
    assert!(!output.join("report (3)").exists());
    assert!(!output.join("last").exists());
    assert!(cx.debug_bounds("stream-replace-output").is_none());

    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |browser| {
        browser.desktop_flow.is_none() || browser.standalone_summary_visible()
    });
    assert_eq!(
        fs::read(output.join("report/keep.txt")).unwrap(),
        b"previous"
    );
    assert_eq!(fs::read(preview).unwrap(), b"gzip payload");
    assert_eq!(
        fs::read(output.join("report (3)/middle.txt")).unwrap(),
        b"\0"
    );
    assert_eq!(fs::read(output.join("last/last")).unwrap(), b"bzip payload");
    assert!([first, middle, last].iter().all(|source| source.is_file()));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn encrypted_headers_keep_a_locked_tab_and_allow_a_retry(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("locked.7z");
    fs::write(
        &archive,
        include_bytes!("../../../../../xc/crates/xc-core/tests/fixtures/locked-headers.7z"),
    )
    .unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new_without_session(window, cx);
        browser.open(archive, cx);
        browser
    });
    wait_for_job_state(&view, cx, |browser| {
        matches!(&browser.tab().unwrap().state, TabState::Locked(locked)
            if locked.message.code == "password_required")
    });
    click_debug(cx, "password-input");
    cx.simulate_input("incorrect fixture password");
    cx.simulate_keystrokes("enter");
    wait_for_job_state(&view, cx, |browser| {
        matches!(&browser.tab().unwrap().state, TabState::Locked(locked)
            if locked.message.code == "wrong_password")
    });
    assert!(view.read_with(cx, |browser, cx| {
        matches!(&browser.tab().unwrap().state, TabState::Locked(locked)
            if locked.field.read(cx).is_empty())
    }));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn skipping_a_locked_archive_removes_its_reserved_folder(cx: &mut TestAppContext) {
    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("locked.7z");
    let output = scratch.path().join("locked");
    fs::write(
        &archive,
        include_bytes!("../../../../../xc/crates/xc-core/tests/fixtures/locked-headers.7z"),
    )
    .unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new_without_session(window, cx);
        browser.begin_desktop(
            crate::DesktopAction::ExtractToFolder,
            vec![archive.clone()],
            window,
            cx,
        );
        browser
    });
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.shown().is_some_and(|job| {
            job.view.pending_question.as_ref().is_some_and(|question| {
                matches!(
                    question.kind,
                    xt_core::engine::questions::QuestionKind::Password {
                        headers_encrypted: true,
                        ..
                    }
                )
            })
        })
    });
    assert!(!output.join("inside").exists());
    click_debug(cx, "password-skip");
    wait_for_job_state(&view, cx, |browser| {
        !output.exists()
            && browser
                .jobs
                .shown()
                .is_some_and(|card| card.skipped_password())
    });
    assert!(archive.is_file());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn extract_to_a_chosen_folder_retries_a_locked_archive_without_writing_plaintext(
    cx: &mut TestAppContext,
) {
    use xt_core::engine::{
        job::{CreateMapped, Engine, Request, SourceMapping, Status},
        questions::Secret,
    };
    let scratch = tempfile::tempdir().unwrap();
    let archive = scratch.path().join("locked.7z");
    let output = scratch.path().join("chosen");
    let source = scratch.path().join("input.txt");
    fs::write(&source, b"chosen destination bytes").unwrap();
    let mut encoding = xt_core::engine::job::CreateEncoding::default();
    encoding.encrypt_with_password = true;
    let key = "fixture Æ 雪";
    let created = Engine::new()
        .start_with_password(
            Request::CreateMapped(CreateMapped {
                archive: archive.clone(),
                sources: vec![SourceMapping {
                    source,
                    member: "member.txt".into(),
                }],
                excludes: vec![],
                follow_symlinks: false,
                one_file_system: false,
                encoding,
                overwrite: Default::default(),
            }),
            Secret::new(key.as_bytes()),
            Default::default(),
        )
        .unwrap()
        .wait();
    assert!(created.succeeded());

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new_without_session(window, cx);
        browser.extract_preferences.archive_folder = false;
        browser.begin_desktop(
            crate::DesktopAction::ExtractTo,
            vec![archive.clone()],
            window,
            cx,
        );
        browser
    });
    wait_for_job_state(&view, cx, |browser| browser.extract_dialog.is_some());
    change(&view, cx, |browser, cx| {
        browser.set_destination(output.clone(), cx)
    });
    assert!(!output.exists());
    click_debug(cx, "extract-submit");
    let asks = |attempt| {
        move |browser: &Browser| {
            browser.jobs.shown().is_some_and(|job| {
                job.view.pending_question.as_ref().is_some_and(|question| {
                    matches!(question.kind, xt_core::engine::questions::QuestionKind::Password {
                    attempt: n, headers_encrypted: true, ..
                } if attempt == n)
                })
            })
        }
    };
    wait_for_job_state(&view, cx, asks(1));
    click_debug(cx, "password-input");
    cx.simulate_input("rejected fixture password");
    click_debug(cx, "password-unlock");
    wait_for_job_state(&view, cx, asks(2));
    assert!(!output.join("member.txt").exists());
    click_debug(cx, "password-input");
    cx.simulate_input(key);
    click_debug(cx, "password-unlock");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .last()
            .is_some_and(|job| job.view.status() == Some(Status::Succeeded))
    });
    assert_eq!(
        fs::read(output.join("member.txt")).unwrap(),
        b"chosen destination bytes"
    );
    assert!(archive.is_file());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn desktop_extract_batch_reuses_one_destination_and_waits_for_conflicts(cx: &mut TestAppContext) {
    use xt_core::{engine::job::Request, job_history::JobHistory};
    let scratch = tempfile::tempdir().unwrap();
    let output = scratch.path().join("output");
    fs::create_dir(&output).unwrap();
    fs::write(output.join("first.txt"), "previous").unwrap();
    fs::write(output.join("third.txt"), "keep this").unwrap();
    let paths: Vec<_> = ["first", "second", "third"]
        .into_iter()
        .map(|name| {
            let path = scratch.path().join(format!("{name}.tar"));
            fixture(&path, &[&format!("{name}.txt")]);
            path
        })
        .collect();
    let records = scratch.path().join("records");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut b = Browser::new_without_session(window, cx);
        b.jobs.test_records = Some(records.clone());
        b.begin_desktop(crate::DesktopAction::ExtractTo, paths.clone(), window, cx);
        b
    });
    cx.simulate_resize(gpui::size(gpui::px(920.), gpui::px(700.)));
    wait_for_job_state(&view, cx, |b| b.extract_dialog.is_some());
    assert!(view.read_with(cx, |b, _| b.tabs.is_empty()));
    change(&view, cx, |b, cx| b.set_destination(output.clone(), cx));
    click_debug(cx, "extract-archive-folder");
    click_debug(cx, "extract-submit");
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.pending_question.is_some())
    });
    assert_eq!(fs::read(output.join("first.txt")).unwrap(), b"previous");
    assert!(!output.join("second.txt").exists());
    assert!(view.read_with(cx, |b, _| b.standalone_step().as_deref()
        == Some("Archive 1 of 3")));
    click_debug(cx, "conflict-replace");
    wait_for_job_state(&view, cx, |b| {
        b.standalone_step().as_deref() == Some("Archive 3 of 3")
            && b.jobs
                .shown()
                .is_some_and(|job| job.view.pending_question.is_some())
    });
    click_debug(cx, "conflict-skip");
    wait_for_job_state(&view, cx, |b| {
        b.desktop_flow.is_none() || b.standalone_summary_visible()
    });
    for name in ["first.txt", "second.txt"] {
        assert_eq!(fs::read(output.join(name)).unwrap(), [0]);
    }
    assert_eq!(fs::read(output.join("third.txt")).unwrap(), b"keep this");
    #[cfg(windows)]
    {
        let notices = cx.shown_system_notifications();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].body.as_ref(), "Completed with issues");
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(cx.delivered_system_notifications().is_empty());
    }
    let mut jobs: Vec<_> = fs::read_dir(records)
        .unwrap()
        .flatten()
        .filter_map(|entry| {
            (entry.path().extension().and_then(|suffix| suffix.to_str()) == Some("json"))
                .then(|| JobHistory::read(&entry.path()).unwrap())
        })
        .collect();
    jobs.sort_by_key(|record| match &record.request {
        Request::Extract(request) => request.archive.clone(),
        other => panic!("expected an Extract request, got {other:?}"),
    });
    assert_eq!(jobs.len(), 3);
    for (record, archive) in jobs.into_iter().zip(paths) {
        let Request::Extract(request) = record.request else {
            panic!("expected Extract");
        };
        assert_eq!(request.archive, archive);
        assert_eq!(request.destination, output);
        assert_eq!(
            record.result.status,
            xt_core::engine::job::Status::Succeeded
        );
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn opening_and_extracting_a_split_selection_processes_it_once(cx: &mut TestAppContext) {
    use xt_core::{engine::browse::volumes::piece_name, job_history::JobHistory};

    let scratch = tempfile::tempdir().unwrap();
    let whole = scratch.path().join("photos.tar");
    fixture(&whole, &["leaf.txt"]);
    let bytes = fs::read(&whole).unwrap();
    let middle = bytes.len() / 2;
    let first = piece_name(&whole, 1);
    let second = piece_name(&whole, 2);
    fs::write(&first, &bytes[..middle]).unwrap();
    fs::write(&second, &bytes[middle..]).unwrap();
    let selected = vec![second, first];
    let records = scratch.path().join("results");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(selected.clone(), window, cx);
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    wait_for_job_state(&view, cx, |b| b.tab().and_then(|t| t.session()).is_some());
    assert!(view.read_with(cx, |b, _| {
        b.tabs.len() == 1 && b.tab().unwrap().session().unwrap().info.volumes == 2
    }));
    cx.update(|window, app| {
        view.update(app, |b, cx| {
            b.begin_desktop(crate::DesktopAction::ExtractToFolder, selected, window, cx);
        });
    });
    wait_for_job_state(&view, cx, |b| {
        b.jobs
            .shown()
            .is_some_and(|job| job.view.status().is_some())
    });
    assert_eq!(
        fs::read(scratch.path().join("photos/leaf.txt")).unwrap(),
        [0]
    );
    let job_files = || {
        fs::read_dir(&records)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry
                    .path()
                    .extension()
                    .is_some_and(|suffix| suffix == "json")
            })
            .collect::<Vec<_>>()
    };
    wait_for_job_state(&view, cx, |_| !job_files().is_empty());
    let jobs = job_files();
    assert_eq!(jobs.len(), 1);
    let result = JobHistory::read(&jobs[0].path()).unwrap().result;
    assert_eq!(result.status, xt_core::engine::job::Status::Succeeded);
    assert!(!scratch.path().join("photos (2)").exists());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn desktop_batch_tries_its_opted_in_secret_then_forgets_a_rejected_one(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            job::{Engine, Open, Request, Status},
            questions::{Answer, Question, QuestionId, QuestionKind},
        },
        jobs::{FakeRunner, FakeScript, FakeStep},
    };
    const INITIAL: &str = "test-batch-first-credential";
    const NEXT: &str = "test-batch-new-credential";
    let scratch = tempfile::tempdir().unwrap();
    let paths: Vec<_> = ["first", "second", "third"]
        .into_iter()
        .map(|name| {
            let path = scratch.path().join(format!("{name}.tar"));
            fixture(&path, &["file.txt"]);
            path
        })
        .collect();
    let done = Engine::new().run(Request::Open(Open {
        archive: paths[0].clone(),
    }));
    let mut cancelled = done.clone();
    cancelled.status = Status::Cancelled;
    let question = |index: usize, id, attempt, accepts: fn(&Answer) -> bool| FakeStep::Question {
        question: Question {
            id: QuestionId(id),
            kind: QuestionKind::Password {
                archive: paths[index].clone(),
                member: None,
                headers_encrypted: false,
                attempt,
            },
        },
        accepts,
    };
    fn first(answer: &Answer) -> bool {
        matches!(answer, Answer::Password {password} if password.expose() == INITIAL.as_bytes())
    }
    fn replacement(answer: &Answer) -> bool {
        matches!(answer, Answer::Password {password} if password.expose() == NEXT.as_bytes())
    }
    let mut runner = FakeRunner::default();
    for steps in [
        vec![question(0, 1, 1, first)],
        vec![question(1, 2, 1, first), question(1, 3, 2, replacement)],
        vec![question(2, 4, 1, replacement)],
    ] {
        runner.enqueue(FakeScript {
            steps,
            result: done.clone(),
            cancelled: cancelled.clone(),
        });
    }
    let records = scratch.path().join("records");
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut b = Browser::new_without_session(window, cx);
        b.jobs.test_records = Some(records.clone());
        b.jobs.runner = Box::new(runner);
        b.begin_desktop(crate::DesktopAction::ExtractHere, paths, window, cx);
        b
    });
    cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(620.)));
    let prompt = |id| {
        move |b: &Browser| {
            b.jobs.shown().is_some_and(|job| {
                job.view
                    .pending_question
                    .as_ref()
                    .is_some_and(|q| q.id == QuestionId(id))
            })
        }
    };
    wait_for_job_state(&view, cx, prompt(1));
    click_debug(cx, "password-input");
    cx.simulate_input(INITIAL);
    click_debug(cx, "password-unlock");
    wait_for_job_state(&view, cx, prompt(3));
    assert!(view.read_with(cx, |b, _| {
        b.desktop_flow.as_ref().unwrap().credential.is_none()
    }));
    click_debug(cx, "password-input");
    cx.simulate_input(NEXT);
    click_debug(cx, "password-unlock");
    wait_for_job_state(&view, cx, |b| {
        b.desktop_flow.is_none() || b.standalone_summary_visible()
    });
    let paths: Vec<_> = fs::read_dir(records)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .count(),
        3
    );
    for path in paths {
        let text = fs::read_to_string(path).unwrap();
        assert!(!text.contains(INITIAL) && !text.contains(NEXT));
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn conflict_buttons_send_each_resolution_with_the_right_scope(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            job::{Engine, Open, Request, Status},
            questions::{
                Answer, Conflict, FileKind, FileState, Question, QuestionId, QuestionKind,
                Resolution, Scope,
            },
        },
        jobs::{FakeRunner, FakeScript, FakeStep},
    };

    type Case = (&'static str, bool, Status, fn(&Answer) -> bool);
    macro_rules! case {
        ($button:literal, $all:expr, $resolution:ident, $scope:ident, $status:ident) => {
            ($button, $all, Status::$status, |answer| {
                matches!(
                    answer,
                    Answer::Conflict {
                        resolution: Resolution::$resolution,
                        scope: Scope::$scope,
                    }
                )
            })
        };
    }
    let cases: [Case; 10] = [
        case!("conflict-replace", false, Replace, Item, Succeeded),
        case!("conflict-replace", true, Replace, Job, Succeeded),
        case!("conflict-newer", false, ReplaceIfNewer, Item, Succeeded),
        case!("conflict-newer", true, ReplaceIfNewer, Job, Succeeded),
        case!("conflict-keep-both", false, KeepBoth, Item, Succeeded),
        case!("conflict-keep-both", true, KeepBoth, Job, Succeeded),
        case!("conflict-skip", false, Skip, Item, Succeeded),
        case!("conflict-skip", true, Skip, Job, Succeeded),
        case!("conflict-stop", false, Cancel, Item, Cancelled),
        case!("conflict-stop", true, Cancel, Item, Cancelled),
    ];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Conflicts.tar");
    fixture(&path, &["file.txt"]);
    let mut fake = FakeRunner::default();
    let result = Engine::new().run(Request::Open(Open {
        archive: path.clone(),
    }));
    assert_eq!(result.status, Status::Succeeded);
    let mut cancelled = result.clone();
    cancelled.status = Status::Cancelled;
    cancelled.outcome = None;
    let existing = FileState {
        kind: FileKind::File,
        size: 1,
        modified: None,
    };
    for (i, (_, _, status, accepts)) in cases.iter().enumerate() {
        let mut steps = Vec::new();
        if cfg!(windows) && i == 0 {
            steps.push(FakeStep::Yield);
        }
        steps.push(FakeStep::Question {
            question: Question {
                id: QuestionId(i as u64 + 1),
                kind: QuestionKind::Conflict(Conflict {
                    path: "file.txt".into(),
                    existing,
                    incoming: FileState {
                        size: 2,
                        ..existing
                    },
                    keep_both_name: "file (1).txt".into(),
                }),
            },
            accepts: *accepts,
        });
        fake.enqueue(FakeScript {
            steps,
            result: if *status == Status::Cancelled {
                cancelled.clone()
            } else {
                result.clone()
            },
            cancelled: cancelled.clone(),
        });
    }
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![path], window, cx);
        browser.jobs.runner = Box::new(fake);
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    for (button, all, status, _) in cases {
        cx.simulate_keystrokes("alt-w");
        let background = cfg!(windows) && button == "conflict-replace" && !all;
        if background {
            wait_for_job_state(&view, cx, |browser| browser.jobs.shown().is_some());
            click_debug(cx, "extract-background");
            assert!(cx.debug_bounds("archive-jobs-attention").is_none());
        }
        wait_for_job_state(&view, cx, |browser| {
            browser
                .jobs
                .cards
                .last()
                .is_some_and(|card| card.view.pending_question.is_some())
        });
        if background {
            assert!(cx.debug_bounds("extract-conflict-dialog").is_none());
            click_debug(cx, "archive-jobs-attention");
        }
        assert!(cx.debug_bounds("extract-conflict-dialog").is_some());
        #[cfg(windows)]
        assert!(view.read_with(cx, |browser, _| {
            matches!(
                browser.taskbar_progress(),
                xx_winapi::taskbar::Progress::Paused(_)
            )
        }));
        if all {
            click_debug(cx, "extract-conflict-all");
        }
        click_debug(cx, button);
        if status == Status::Cancelled {
            assert!(view.read_with(cx, |browser, _| {
                let card = browser.jobs.shown().unwrap();
                card.is_cancelling() && card.view.pending_question.is_some()
            }));
            assert!(cx.debug_bounds("extract-conflict-dialog").is_none());
            assert!(cx.debug_bounds("extract-progress-dialog").is_some());
            #[cfg(windows)]
            assert!(view.read_with(cx, |browser, _| {
                !matches!(
                    browser.taskbar_progress(),
                    xx_winapi::taskbar::Progress::Paused(_)
                )
            }));
        }
        wait_for_job_state(&view, cx, |browser| {
            browser
                .jobs
                .cards
                .last()
                .is_some_and(|card| card.view.status() == Some(status))
        });
        assert!(cx.debug_bounds("extract-conflict-dialog").is_none());
        #[cfg(windows)]
        assert!(view.read_with(cx, |browser, _| {
            browser.taskbar_progress() == xx_winapi::taskbar::Progress::None
        }));
        click_debug(cx, "extract-result-close");
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn password_retry_batch_skip_cancel_and_records_do_not_leak(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            job::{Engine, Open, Request, Status},
            questions::{Answer, Question, QuestionId, QuestionKind},
        },
        jobs::{FakeRunner, FakeScript, FakeStep},
    };
    const WRONG: &str = "temporary-test-incorrect";
    const RIGHT: &str = "temporary-test-unlock";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Password fixture.tar");
    fixture(&path, &["file.txt"]);
    let other = dir.path().join("Other archive.tar");
    let records = dir.path().join("jobs");
    let result = Engine::new().run(Request::Open(Open {
        archive: path.clone(),
    }));
    assert_eq!(result.status, Status::Succeeded);
    let mut cancelled = result.clone();
    cancelled.status = Status::Cancelled;
    cancelled.outcome = None;
    let question = |id, archive: &Path, attempt, accepts: fn(&Answer) -> bool| FakeStep::Question {
        question: Question {
            id: QuestionId(id),
            kind: QuestionKind::Password {
                archive: archive.to_owned(),
                member: Some("file.txt".into()),
                attempt,
                headers_encrypted: false,
            },
        },
        accepts,
    };
    let mut fake = FakeRunner::default();
    fake.enqueue(FakeScript {
        steps: vec![
            question(1, &path, 1, |answer| {
                matches!(answer, Answer::Password { password } if password.expose() == WRONG.as_bytes())
            }),
            question(2, &path, 2, |answer| {
                matches!(answer, Answer::Password { password } if password.expose() == RIGHT.as_bytes())
            }),
            question(3, &other, 1, |answer| {
                matches!(answer, Answer::Password { password } if password.expose() == RIGHT.as_bytes())
            }),
        ],
        result: result.clone(),
        cancelled: cancelled.clone(),
    });
    fake.enqueue(FakeScript {
        steps: vec![question(4, &other, 1, |answer| {
            matches!(answer, Answer::Skip)
                || matches!(answer, Answer::Password { password } if password.expose() == RIGHT.as_bytes())
        })],
        result: result.clone(),
        cancelled: cancelled.clone(),
    });
    fake.enqueue(FakeScript {
        steps: vec![question(5, &path, 1, |_| false)],
        result,
        cancelled,
    });

    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![path], window, cx);
        browser.jobs.runner = Box::new(fake);
        browser.jobs.test_records = Some(records.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-w");
    let waiting_for = |id| {
        move |browser: &Browser| {
            browser.jobs.shown().is_some_and(|card| {
                card.view
                    .pending_question
                    .as_ref()
                    .is_some_and(|question| question.id == QuestionId(id))
            })
        }
    };
    wait_for_job_state(&view, cx, waiting_for(1));
    assert!(cx.debug_bounds("password-dialog").is_some());
    assert!(cx.debug_bounds("password-wrong").is_none());
    click_debug(cx, "password-input");
    cx.simulate_input(WRONG);
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert!(
        !cx.read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| text == WRONG)
    );
    click_debug(cx, "password-unlock");

    wait_for_job_state(&view, cx, waiting_for(2));
    assert!(cx.debug_bounds("password-wrong").is_some());
    click_debug(cx, "password-input");
    cx.simulate_input(RIGHT);
    click_debug(cx, "password-show");
    click_debug(cx, "password-input");
    cx.simulate_keystrokes("ctrl-a ctrl-c");
    assert!(
        !cx.read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| text == RIGHT)
    );
    click_debug(cx, "password-show");
    click_debug(cx, "password-unlock");
    let finished = |status| {
        move |browser: &Browser| {
            browser
                .jobs
                .shown()
                .is_some_and(|card| card.view.status() == Some(status))
        }
    };
    // No typing in the third question. The opted-in batch copy answers it.
    wait_for_job_state(&view, cx, finished(Status::Succeeded));
    let assert_no_leak = |text: &str| {
        assert!(
            !text.contains(WRONG) && !text.contains(RIGHT),
            "credential leaked"
        );
    };
    view.read_with(cx, |browser, _| {
        let card = browser.jobs.shown().unwrap();
        assert_no_leak(&format!("{:?} {:?}", card.view.log(), card.view.result));
        assert!(!card.passwords.is_prompting());
    });
    click_debug(cx, "extract-result-close");

    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, waiting_for(4));
    assert!(cx.debug_bounds("password-dialog").is_some());
    cx.simulate_input(RIGHT);
    click_debug(cx, "password-skip");
    wait_for_job_state(&view, cx, finished(Status::Succeeded));
    click_debug(cx, "extract-result-close");

    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, waiting_for(5));
    cx.simulate_input(WRONG);
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |browser, _| {
        let card = browser.jobs.shown().unwrap();
        assert!(card.is_cancelling() && card.view.pending_question.is_some());
        assert!(!card.passwords.is_prompting());
    });
    assert!(cx.debug_bounds("password-dialog").is_none());
    assert!(cx.debug_bounds("extract-progress-dialog").is_some());
    wait_for_job_state(&view, cx, finished(Status::Cancelled));
    wait_for_job_state(&view, cx, |_| {
        fs::read_dir(&records).map_or(0, |entries| {
            entries
                .flatten()
                .filter(|file| file.path().extension().is_some_and(|ext| ext == "json"))
                .count()
        }) == 3
    });
    for file in fs::read_dir(&records).unwrap() {
        let file = file.unwrap().path();
        assert_no_leak(&fs::read_to_string(file).unwrap());
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn progress_renders_live_events_partial_retry_and_cancellation(cx: &mut TestAppContext) {
    use xt_core::{
        engine::{
            ErrorKind, ErrorReport,
            diagnostics::Warning,
            job::{Engine, EntryReport, Open, Outcome, Request, Status},
            progress::{EntryOutcome, Event, Phase, Summary},
            questions::{Action, Answer, Question, QuestionId, QuestionKind},
        },
        jobs::{FakeRunner, FakeScript, FakeStep, LogTag},
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Events.tar");
    fixture(&path, &["bad.txt", "good.txt"]);
    let mut success = Engine::new().run(Request::Open(Open {
        archive: path.clone(),
    }));
    assert_eq!(success.status, Status::Succeeded);
    success.outcome = Some(Outcome::Extracted { entries: 1 });
    let mut partial = success.clone();
    partial.status = Status::Partial;
    partial.failed = vec![EntryReport {
        path: "bad.txt".into(),
        reason: ErrorReport {
            kind: ErrorKind::Truncated,
            message: "Member ends early".into(),
            suggestion: None,
            archive: Some(path.clone()),
            member: Some("bad.txt".into()),
        },
    }];
    let mut cancelled = success.clone();
    cancelled.status = Status::Cancelled;
    cancelled.outcome = None;
    let mut failed = cancelled.clone();
    failed.status = Status::Failed;
    failed.error = Some(ErrorReport {
        kind: ErrorKind::NoSpace,
        message: "Fixture destination is full".into(),
        suggestion: None,
        archive: Some(path.clone()),
        member: None,
    });
    let warning = Warning::OtherFilesystem {
        path: "outside".into(),
    };
    let mut fake = FakeRunner::default();
    fake.enqueue(FakeScript {
        steps: vec![
            FakeStep::Event(Event::Phase(Phase::Extracting)),
            FakeStep::Event(Event::Totals {
                entries: Some(2),
                bytes: Some(75),
            }),
            FakeStep::Event(Event::Warning(warning.clone())),
            FakeStep::Event(Event::EntryStarted {
                id: 1,
                path: "bad.txt".into(),
                size: Some(25),
            }),
            FakeStep::Event(Event::Bytes {
                input: 25,
                output: 0,
            }),
            FakeStep::Event(Event::EntryFinished {
                id: 1,
                outcome: EntryOutcome::Failed,
                entries_done: 1,
            }),
            FakeStep::Event(Event::EntryStarted {
                id: 2,
                path: "good.txt".into(),
                size: Some(50),
            }),
            FakeStep::Yield,
            FakeStep::Question {
                question: Question {
                    id: QuestionId(1),
                    kind: QuestionKind::Confirmation {
                        action: Action::KeepSpecialPermissions,
                        path: "good.txt".into(),
                        message: "Keep special permissions?".into(),
                    },
                },
                accepts: |answer| matches!(answer, Answer::Confirm { yes: true }),
            },
            FakeStep::Event(Event::Bytes {
                input: 75,
                output: 50,
            }),
            FakeStep::Event(Event::EntryFinished {
                id: 2,
                outcome: EntryOutcome::Done,
                entries_done: 2,
            }),
            FakeStep::Event(Event::Finished(Summary {
                input: 75,
                output: 50,
                entries: 2,
            })),
        ],
        result: partial,
        cancelled: cancelled.clone(),
    });
    fake.enqueue(FakeScript {
        steps: Vec::new(),
        result: success.clone(),
        cancelled: cancelled.clone(),
    });
    fake.enqueue(FakeScript {
        steps: vec![
            FakeStep::Event(Event::Phase(Phase::Extracting)),
            FakeStep::Yield,
            FakeStep::Yield,
        ],
        result: success,
        cancelled: cancelled.clone(),
    });
    fake.enqueue(FakeScript {
        steps: Vec::new(),
        result: failed,
        cancelled,
    });
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![path], window, cx);
        browser.jobs.runner = Box::new(fake);
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser
            .jobs
            .cards
            .last()
            .is_some_and(|card| card.view.current_entry() == Some(Path::new("good.txt")))
    });
    assert!(cx.debug_bounds("extract-job-log").is_some());
    assert!(cx.debug_bounds("dialog-subtitle").is_none());
    assert!(cx.debug_bounds("extract-current-entry").is_some());
    view.read_with(cx, |browser, _| {
        let model = &browser.jobs.cards[0].view;
        assert_eq!(model.status(), None);
        assert_eq!(model.meter.phase, Phase::Extracting);
        assert_eq!(model.meter.input, 25);
        assert_eq!(model.entries_total, Some(2));
        assert_eq!(model.meter.entries_done, 1);
        assert_eq!(model.problems(), 1);
        assert_eq!(model.warnings(), &[warning]);
        assert!(
            model
                .log()
                .iter()
                .any(|line| line.tag == LogTag::Error && line.text == "bad.txt")
        );
    });
    click_debug(cx, "extract-log-toggle");
    assert!(cx.debug_bounds("extract-job-log").is_none());
    click_debug(cx, "extract-log-toggle");
    assert!(cx.debug_bounds("extract-job-log").is_some());
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.pending_question.is_some()
    });
    assert!(cx.debug_bounds("engine-confirmation").is_some());
    click_debug(cx, "question-accept");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.status() == Some(Status::Partial)
    });
    assert!(cx.debug_bounds("extract-current-entry").is_none());
    view.read_with(cx, |browser, _| {
        let model = &browser.jobs.cards[0].view;
        assert_eq!(model.meter.input, 75);
        assert_eq!(model.meter.output, 50);
        assert_eq!(model.completed_member_bytes, 50);
        assert!(model.current_entry().is_none());
        assert_eq!(model.log().back().unwrap().text, "Completed with errors");
    });
    click_debug(cx, "extract-retry");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.status() == Some(Status::Succeeded)
    });
    click_debug(cx, "extract-result-close");
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.meter.phase == Phase::Extracting
    });
    click_debug(cx, "extract-job-cancel");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.status() == Some(Status::Cancelled)
    });
    assert!(cx.debug_bounds("extract-result-close").is_some());
    assert!(cx.debug_bounds("extract-retry").is_none());
    click_debug(cx, "extract-result-close");
    cx.simulate_keystrokes("alt-w");
    wait_for_job_state(&view, cx, |browser| {
        browser.jobs.cards[0].view.status() == Some(Status::Failed)
    });
    assert!(cx.debug_bounds("extract-result-error").is_some());
    assert!(cx.debug_bounds("extract-retry").is_none());
}

pub(super) fn fixture(path: &Path, rows: &[&str]) {
    let mut writer = tar::Builder::new(fs::File::create(path).unwrap());
    for name in rows {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o644);
        header.set_size(1);
        writer
            .append_data(&mut header, name, Cursor::new([0]))
            .unwrap();
    }
    writer.finish().unwrap();
}

#[cfg(all(debug_assertions, unix))]
fn test_path_name(bytes: &[u8]) -> &std::ffi::OsStr {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes)
}

#[cfg(all(debug_assertions, windows))]
fn test_path_name(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    let wide: Vec<u16> = bytes.iter().copied().map(u16::from).collect();
    std::ffi::OsString::from_wide(&wide)
}

fn change(
    view: &Entity<Browser>,
    cx: &mut VisualTestContext,
    f: impl FnOnce(&mut Browser, &mut gpui::Context<Browser>),
) {
    view.update(cx, f);
    cx.run_until_parked();
}

#[gpui::test]
fn open_and_view_handoff_the_exact_member_and_clean_up_on_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("xxtract");
    let archive = dir.path().join("Open.tar");
    let members = [
        "folder/hello world.txt",
        "picture.png",
        "installer.MsIx",
        "script.CMD",
    ];
    fixture(&archive, &members);
    #[cfg(windows)]
    fs::write(zone_identifier(&archive), INTERNET_ZONE).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![archive], window, cx);
        browser.members.set_test_root(runtime.clone());
        browser
    });
    cx.run_until_parked();
    let focus = view.read_with(cx, |browser, _| browser.list_focus.clone());
    cx.update(|window, app| focus.focus(window, app));
    let (folder, first, second) = view.read_with(cx, |browser, _| {
        let session = browser.tab().unwrap().session().unwrap();
        (
            session.lookup("folder").unwrap(),
            session.lookup("folder/hello world.txt").unwrap(),
            session.lookup("picture.png").unwrap(),
        )
    });
    change(&view, cx, |browser, cx| {
        browser.select_row(folder, Modifiers::default(), cx)
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().dir),
        folder
    );
    assert!(cx.opened_url().is_none());
    change(&view, cx, |browser, cx| {
        browser.select_row(first, Modifiers::default(), cx)
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let uri = cx
        .opened_url()
        .expect("Open should hand the copy to the desktop");
    assert!(uri.ends_with("/hello%20world.txt"));
    let first_copy = url::Url::parse(&uri).unwrap().to_file_path().unwrap();
    assert_eq!(fs::read(&first_copy).unwrap(), b"\0");
    assert!(first_copy.starts_with(&runtime));

    cx.simulate_keystrokes("alt-up");
    change(&view, cx, |browser, cx| {
        browser.select_row(second, Modifiers::default(), cx)
    });
    cx.simulate_keystrokes("f3");
    cx.run_until_parked();
    let uri = cx
        .opened_url()
        .expect("View should hand the copy to the desktop");
    assert!(uri.ends_with("/picture.png"));
    let second_copy = url::Url::parse(&uri).unwrap().to_file_path().unwrap();
    assert_eq!(fs::read(&second_copy).unwrap(), b"\0");
    #[cfg(windows)]
    {
        for copy in [&first_copy, &second_copy] {
            assert_eq!(fs::read(zone_identifier(copy)).unwrap(), INTERNET_ZONE);
        }
        for name in ["installer.MsIx", "script.CMD"] {
            change(&view, cx, |browser, cx| {
                let row = browser
                    .tab()
                    .unwrap()
                    .session()
                    .unwrap()
                    .lookup(name)
                    .unwrap();
                browser.select_row(row, Modifiers::default(), cx);
            });
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
            assert_eq!(cx.opened_url().as_deref(), Some(uri.as_str()));
            assert_eq!(
                view.read_with(cx, |browser, _| browser.notice.clone())
                    .as_deref(),
                Some("This file type can run code. Use Extract to…")
            );
        }
    }
    assert!(
        first_copy.exists(),
        "viewers can still be using the first copy"
    );

    assert!(
        !cx.simulate_close(),
        "close waits for temporary file cleanup"
    );
    drop(view);
    cx.run_until_parked();
    assert!(!first_copy.exists());
    assert!(!second_copy.exists());
    assert!(!runtime.join(std::process::id().to_string()).exists());
}

#[cfg(windows)]
const INTERNET_ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

#[cfg(windows)]
fn zone_identifier(path: &Path) -> std::path::PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    name.into()
}

#[cfg(debug_assertions)]
#[gpui::test]
fn dragging_out_hands_the_selected_file_and_folder_to_the_platform(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("xxtract");
    let archive = dir.path().join("Drag.tar");
    fixture(
        &archive,
        &["folder/leaf.txt", "selected.txt", "ignored.txt"],
    );
    #[cfg(windows)]
    fs::write(zone_identifier(&archive), INTERNET_ZONE).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![archive.clone()], window, cx);
        browser.members.set_test_root(runtime.clone());
        browser
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| b.tab().and_then(|t| t.session()).is_some());
    let (folder, file) = view.read_with(cx, |b, _| {
        let session = b.tab().unwrap().session().unwrap();
        (
            session.lookup("folder").unwrap(),
            session.lookup("selected.txt").unwrap(),
        )
    });
    change(&view, cx, |b, cx| {
        b.select_row(folder, Modifiers::default(), cx);
        b.select_row(
            file,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
            cx,
        );
    });
    let selector = Box::leak(format!("member-{}", file.0).into_boxed_str());
    let start = cx.debug_bounds(selector).unwrap().center();
    let mods = Modifiers::default();
    let inside = start + gpui::point(gpui::px(24.), gpui::px(0.));
    #[cfg(windows)]
    {
        cx.simulate_mouse_down(start, gpui::MouseButton::Left, mods);
        cx.simulate_mouse_move(inside, gpui::MouseButton::Left, mods);
        wait_for_job_state(&view, cx, |b| b.staged_drag().is_some());
        let cancelled = view.read_with(cx, |b, _| {
            b.staged_drag().unwrap().as_ref().unwrap().paths.clone()
        });
        assert!(cancelled.iter().all(|(path, _)| path.exists()));
        cx.simulate_mouse_up(inside, gpui::MouseButton::Left, mods);
        change(&view, cx, |b, cx| b.simulate_native_drop_result(false, cx));
        wait_for_job_state(&view, cx, |b| b.member_drag.pending == 0);
        assert!(cancelled.iter().all(|(path, _)| !path.exists()));
        assert!(view.read_with(cx, |b, _| b.handed_off_drag().is_none()));
    }
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_move(inside, gpui::MouseButton::Left, mods);
    wait_for_job_state(&view, cx, |b| b.staged_drag().is_some());
    let staged = view.read_with(cx, |b, _| {
        b.staged_drag().unwrap().as_ref().unwrap().paths.clone()
    });
    let outside = gpui::point(gpui::px(1400.), gpui::px(430.));
    cx.simulate_mouse_move(outside, gpui::MouseButton::Left, mods);
    assert!(view.read_with(cx, |b, _| {
        b.handed_off_drag().is_some_and(|copy| copy.paths == staged)
    }));
    assert_eq!(staged.len(), 2);
    assert!(staged.iter().all(|(path, _)| path.starts_with(&runtime)));
    let [(folder, true), (file, false)] = staged.as_slice() else {
        panic!("expected selected roots");
    };
    assert_eq!(fs::read(folder.join("leaf.txt")).unwrap(), [0]);
    assert_eq!(fs::read(file).unwrap(), [0]);
    #[cfg(windows)]
    for path in [folder.join("leaf.txt"), file.clone()] {
        assert_eq!(fs::read(zone_identifier(&path)).unwrap(), INTERNET_ZONE);
    }
    assert!(!file.parent().unwrap().join("ignored.txt").exists());
    cx.simulate_mouse_up(outside, gpui::MouseButton::Left, mods);
    assert!(file.exists());
    assert!(!cx.simulate_close());
    drop(view);
    cx.run_until_parked();
    assert!(!file.exists());
}

#[gpui::test]
fn opens_tabs_navigates_sorts_searches_selects_and_reorders(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("Photos.tar");
    let doc = dir.path().join("Docs.tar");
    fixture(
        &photos,
        &["album/Frame2.txt", "album/Frame10.txt", "outside.txt"],
    );
    fixture(&doc, &["document.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![photos.clone(), doc.clone()], window, cx)
    });
    cx.run_until_parked();
    let (a, b) = view.read_with(cx, |browser, _| {
        assert_eq!(browser.tabs.len(), 2);
        assert_eq!(browser.tab().unwrap().name(), "Docs.tar");
        (browser.tabs[0].id, browser.tabs[1].id)
    });
    cx.simulate_keystrokes("ctrl-tab");
    assert_eq!(view.read_with(cx, |browser, _| browser.active), Some(a));
    change(&view, cx, |browser, cx| browser.open(photos.clone(), cx));
    assert_eq!(view.read_with(cx, |browser, _| browser.tabs.len()), 2);
    let album = view.read_with(cx, |browser, _| {
        browser
            .tab()
            .unwrap()
            .session()
            .unwrap()
            .lookup("album")
            .unwrap()
    });
    change(&view, cx, |browser, cx| browser.navigate(album, cx));
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().view.rows[0]
            .name
            .clone()),
        "Frame2.txt"
    );
    change(&view, cx, |browser, cx| browser.set_sort(Column::Name, cx));
    let (first, last) = view.read_with(cx, |browser, _| {
        let view = &browser.tab().unwrap().view;
        assert_eq!(view.rows[0].name, "Frame10.txt");
        (view.rows[0].id, view.rows[1].id)
    });
    change(&view, cx, |browser, cx| {
        browser.select_row(first, Modifiers::default(), cx)
    });
    change(&view, cx, |browser, cx| {
        browser.select_row(
            last,
            Modifiers {
                shift: true,
                ..Default::default()
            },
            cx,
        )
    });
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().selection.count),
        2
    );
    change(&view, cx, |browser, cx| {
        browser.search_query("outside".into(), true, cx)
    });
    view.read_with(cx, |browser, _| {
        let tab = browser.tab().unwrap();
        assert!(matches!(tab.query, Query::Archive(_)));
        assert_eq!(tab.view.rows[0].path, "outside.txt");
    });
    change(&view, cx, |browser, cx| browser.history(false, cx));
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().view.rows.len()),
        2
    );
    change(&view, cx, |browser, cx| browser.move_tab(a, b, cx));
    assert_eq!(view.read_with(cx, |browser, _| browser.tabs[1].id), a);
    change(&view, cx, |browser, cx| browser.close(a, cx));
    assert_eq!(view.read_with(cx, |browser, _| browser.active), Some(b));
}

#[gpui::test]
fn keyboard_tree_navigation_and_invalid_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let photos = dir.path().join("Photos.tar");
    let bad = dir.path().join("Readme.zip");
    fixture(&photos, &["alpha/child.txt", "zeta/child.txt"]);
    fs::write(&bad, "Not an archive").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![photos], window, cx));
    cx.run_until_parked();
    let tree = view.read_with(cx, |browser, _| browser.tree_focus.clone());
    cx.update(|window, app| tree.focus(window, app));
    cx.simulate_keystrokes("down enter");
    assert_eq!(
        view.read_with(cx, |browser, _| browser
            .tab()
            .unwrap()
            .view
            .crumbs
            .last()
            .unwrap()
            .label
            .clone()),
        "alpha"
    );
    change(&view, cx, |browser, cx| browser.open(bad, cx));
    assert!(view.read_with(cx, |browser, _| matches!(
        browser.tab().unwrap().state,
        TabState::Failed(_)
    )));
}

#[gpui::test]
fn chooser_opens_selected_paths_and_cancel_keeps_tabs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Selected.tar");
    fixture(&path, &["hello.txt"]);
    cx.update(crate::init);
    let handle = cx.add_window(|window, cx| {
        let browser = cx.new(|cx| Browser::new(Vec::new(), window, cx));
        BrowserFrame::new(browser, cx)
    });
    let view = handle
        .root(cx)
        .unwrap()
        .read_with(cx, |frame, _| frame.browser.clone());
    cx.run_until_parked();
    cx.simulate_keystrokes(handle.into(), "ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.multiple && options.files && !options.directories);
        Some(vec![path.clone()])
    });
    cx.run_until_parked();
    view.read_with(cx, |browser, _| {
        assert_eq!(browser.tabs.len(), 1);
        assert!(browser.tab().unwrap().session().is_some());
    });
    cx.simulate_keystrokes(handle.into(), "ctrl-o");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |browser, _| browser.tabs.len()), 1);
}

#[gpui::test]
fn menu_keys_dispatch_and_return_focus(cx: &mut TestAppContext) {
    use gpui::Focusable;
    use xt_core::state::ViewMode;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Keyboard.tar");
    fixture(&path, &["album/Image.CR3", "hello.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![path], window, cx));
    cx.run_until_parked();
    let list = view.read_with(cx, |browser, _| browser.list_focus.clone());
    cx.update(|window, app| list.focus(window, app));
    cx.simulate_keystrokes("alt-v down");
    view.read_with(cx, |browser, _| {
        assert_eq!(browser.menu, Some(Menu::View));
        assert_eq!(
            browser.menu_row,
            Some(1),
            "List is reachable from the View menu"
        );
    });
    cx.simulate_keystrokes("enter");
    assert!(view.read_with(cx, |browser, _| browser.tab().unwrap().mode
        == ViewMode::List
        && browser.menu.is_none()));
    assert!(cx.update(|window, _| list.is_focused(window)));
    cx.simulate_keystrokes("alt-v home down down down enter");
    assert!(view.read_with(cx, |browser, _| !browser.show_folders
        && browser.menu.is_none()));
    assert!(cx.update(|window, _| list.is_focused(window)));
    cx.simulate_keystrokes("f9 ctrl-a");
    assert!(view.read_with(cx, |browser, _| browser.show_folders
        && browser.tab().unwrap().current().is_some()));

    cx.simulate_keystrokes("alt-v end up right");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.menu),
        Some(Menu::Sort)
    );
    cx.simulate_keystrokes("left escape");
    assert_eq!(view.read_with(cx, |browser, _| browser.menu), None);
    assert!(cx.update(|window, _| list.is_focused(window)));

    cx.simulate_keystrokes("f1");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.menu),
        Some(Menu::Shortcuts)
    );
    cx.simulate_keystrokes("left end enter");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.menu),
        Some(Menu::About)
    );
    cx.simulate_keystrokes("escape ctrl-f");
    let input = view.read_with(cx, |browser, app| browser.search.focus_handle(app));
    assert!(cx.update(|window, _| input.is_focused(window)));
    cx.simulate_input("hello");
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().query.clone()),
        Query::Folder("hello".into())
    );
    cx.simulate_keystrokes("escape");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().query.clone()),
        Query::All
    );
    assert!(cx.update(|window, _| list.is_focused(window)));
}

#[cfg(all(debug_assertions, windows))]
#[gpui::test]
fn copying_an_archive_folder_stages_its_marked_members(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("copies");
    let archive = dir.path().join("Copy.tar");
    fixture(&archive, &["folder/leaf.txt", "excluded.txt"]);
    fs::write(zone_identifier(&archive), INTERNET_ZONE).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![archive], window, cx);
        browser.members.set_test_root(runtime);
        browser
    });
    wait_for_job_state(&view, cx, |b| {
        b.tab().and_then(|tab| tab.session()).is_some()
    });
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            let folder = browser
                .tab()
                .unwrap()
                .session()
                .unwrap()
                .lookup("folder")
                .unwrap();
            browser.select_row(folder, Modifiers::default(), cx);
            browser.list_focus.focus(window, cx);
        })
    });
    cx.simulate_keystrokes("ctrl-c");
    wait_for_job_state(&view, cx, |browser| browser.handed_off_drag().is_some());
    let paths = view.read_with(cx, |browser, _| {
        browser.handed_off_drag().unwrap().paths.clone()
    });
    let [(folder, true)] = paths.as_slice() else {
        panic!("expected one copied folder")
    };
    let member = folder.join("leaf.txt");
    assert_eq!(fs::read(&member).unwrap(), [0]);
    assert_eq!(fs::read(zone_identifier(&member)).unwrap(), INTERNET_ZONE);
    assert!(!folder.with_file_name("excluded.txt").exists());
    assert!(!cx.simulate_close());
    drop(view);
    cx.run_until_parked();
    assert!(!member.exists());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn enter_browses_a_nested_zip_inside_xxtract(cx: &mut TestAppContext) {
    use xt_core::engine::{
        archive::Format,
        job::{Create, Engine, Request},
    };
    let dir = tempfile::tempdir().unwrap();
    let runtime = dir.path().join("nested-copies");
    let leaf = dir.path().join("searchable.txt");
    std::fs::write(&leaf, "Contents of the nested ZIP").unwrap();
    let inner = dir.path().join("inside.zip");
    let outer = dir.path().join("outer.zip");
    for (archive, source) in [(&inner, leaf), (&outer, inner.clone())] {
        Engine::new()
            .run(Request::Create(Create {
                archive: archive.clone(),
                sources: vec![source],
                format: Some(Format::Zip),
                level: None,
                overwrite: false,
            }))
            .into_outcome()
            .unwrap();
    }
    fs::remove_file(inner).unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        let mut browser = Browser::new(vec![outer], window, cx);
        browser.members.set_test_root(runtime.clone());
        browser
    });
    wait_for_job_state(&view, cx, |browser| {
        browser.tab().and_then(|tab| tab.session()).is_some()
    });
    cx.update(|window, app| {
        view.update(app, |browser, cx| {
            let member = browser
                .tab()
                .unwrap()
                .session()
                .unwrap()
                .lookup("inside.zip")
                .unwrap();
            browser.select_row(member, Modifiers::default(), cx);
            browser.list_focus.focus(window, cx);
        })
    });
    cx.simulate_keystrokes("enter");
    wait_for_job_state(&view, cx, |b| {
        b.tabs.len() == 2 && b.tab().and_then(|tab| tab.session()).is_some()
    });
    assert!(cx.opened_url().is_none());
    let copy = view.read_with(cx, |b, _| {
        let nested = b.tab().unwrap();
        let session = nested.session().unwrap();
        assert!(session.lookup("searchable.txt").is_some());
        assert!(session.trash_source().is_none());
        assert!(session.check_editable().is_err());
        assert_eq!(
            nested.nested.as_ref().unwrap().destination,
            b.tabs[0].path.parent().unwrap()
        );
        nested.path.clone()
    });
    assert!(
        copy.canonicalize()
            .unwrap()
            .starts_with(runtime.canonicalize().unwrap())
    );
    assert!(!cx.simulate_close());
    drop(view);
    cx.run_until_parked();
    assert!(!copy.exists());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn entry_actions_open_by_keyboard_and_return_to_the_list(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Entries.tar");
    fixture(&path, &["alpha.txt", "beta.txt", "gamma.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![path], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |browser| {
        browser.tab().unwrap().view.rows.len() == 3
    });
    let list = view.read_with(cx, |browser, _| browser.list_focus.clone());
    cx.update(|window, app| list.focus(window, app));

    cx.simulate_keystrokes("escape shift-f10");
    view.read_with(cx, |browser, _| {
        assert_eq!(browser.menu, Some(Menu::Entry));
        let tab = browser.tab().unwrap();
        assert_eq!(tab.current().unwrap().path, "alpha.txt");
        assert_eq!(tab.selection.count, 1);
    });
    cx.simulate_keystrokes("end up enter");
    cx.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("alpha.txt".into())
    );
    assert!(cx.update(|window, _| list.is_focused(window)));

    cx.simulate_keystrokes("ctrl-a menu");
    view.read_with(cx, |browser, _| {
        assert_eq!(browser.menu, Some(Menu::Entry));
        assert_eq!(browser.tab().unwrap().selection.count, 3);
    });
    cx.simulate_keystrokes("escape home");
    cx.simulate_modifiers_change(Modifiers {
        control: true,
        ..Modifiers::default()
    });
    cx.simulate_keystrokes("ctrl-down ctrl-down");
    cx.simulate_modifiers_change(Modifiers::default());
    view.read_with(cx, |browser, _| {
        let tab = browser.tab().unwrap();
        let cursor = tab.current().unwrap();
        assert_eq!(cursor.path, "gamma.txt");
        assert!(!tab.selection.contains(cursor.id));
    });
    cx.simulate_keystrokes("shift-f10");
    view.read_with(cx, |browser, _| {
        assert_eq!(browser.menu, Some(Menu::Entry));
        let tab = browser.tab().unwrap();
        assert_eq!(tab.current().unwrap().path, "gamma.txt");
        assert_eq!(tab.selection.count, 1);
    });

    for (keys, selector, row_height) in [
        ("escape ctrl-2 menu", "archive-compact-list", 29.),
        ("escape ctrl-3 shift-f10", "archive-thumbnails", 126.),
    ] {
        cx.simulate_keystrokes(keys);
        let (anchor, line) = view.read_with(cx, |browser, _| {
            assert_eq!(browser.menu, Some(Menu::Entry));
            let tab = browser.tab().unwrap();
            let cursor = tab.current().unwrap();
            assert_eq!(cursor.path, "gamma.txt");
            let line = tab.view.positions[&cursor.id] / tab.visual_columns;
            (browser.menu_point.unwrap(), line)
        });
        let bounds = cx.debug_bounds(selector).unwrap();
        assert!(
            bounds.contains(&anchor),
            "{selector} anchor {anchor:?} outside {bounds:?}"
        );
        let row_bottom = bounds.top() + crate::scale::px(row_height) * (line + 1);
        assert!((anchor.y - row_bottom).abs() <= gpui::px(1.), "{selector}");
    }
    cx.simulate_keystrokes("escape");
    assert!(cx.update(|window, _| list.is_focused(window)));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn column_menu_toggles_visibility_without_hiding_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Columns.tar");
    fixture(&path, &["hello.txt"]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![path], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    let name = Column::ALL
        .iter()
        .position(|column| *column == Column::Name)
        .unwrap();
    let size = Column::ALL
        .iter()
        .position(|column| *column == Column::Size)
        .unwrap();
    let point = cx.debug_bounds("archive-column-1").unwrap().center();
    cx.simulate_mouse_down(point, gpui::MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(view.read_with(cx, |browser, _| browser.dropdown.is_some()));
    cx.simulate_keystrokes("down enter");
    view.read_with(cx, |browser, _| {
        assert!(browser.col_hidden[size]);
        assert!(!browser.col_hidden[name]);
    });
    cx.simulate_keystrokes("enter escape");
    assert!(view.read_with(cx, |browser, _| !browser.col_hidden[size]
        && browser.dropdown.is_none()));

    let header = cx.debug_bounds("archive-column-2").unwrap();
    let start = gpui::point(header.right() - gpui::px(2.), header.center().y);
    let end = start + gpui::point(gpui::px(40.), gpui::px(0.));
    let mods = Modifiers::default();
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_move(
        start + gpui::point(gpui::px(16.), gpui::px(0.)),
        gpui::MouseButton::Left,
        mods,
    );
    cx.simulate_mouse_move(end, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_up(end, gpui::MouseButton::Left, mods);
    let width = view.read_with(cx, |browser, _| browser.col_widths[size]);
    assert!(
        (width - 124.).abs() < 4.,
        "drag should grow Size by about 40 px, got {width}"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn file_drops_over_an_archive_offer_edit_and_drops_on_tabs_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Dropped.tar");
    let bad = dir.path().join("Plain.txt");
    fixture(&path, &["hello.txt"]);
    fs::write(&bad, "Not an archive").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    let tabs = cx.debug_bounds("archive-tabs").unwrap().center();
    let drop_at = |cx: &mut VisualTestContext, position, path| {
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position,
            paths: gpui::ExternalPaths([path].into_iter().collect()),
        });
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.run_until_parked();
    };
    drop_at(cx, tabs, path);
    assert!(view.read_with(cx, |browser, _| browser.tab().unwrap().session().is_some()));
    let list = cx.debug_bounds("files-pane").unwrap().center();
    drop_at(cx, list, bad.clone());
    assert!(view.read_with(cx, |browser, _| browser.tabs.len() == 1
        && browser.edit_dialog.is_some()));
    click_debug(cx, "edit-cancel");
    drop_at(cx, tabs, bad);
    assert!(view.read_with(cx, |browser, _| browser.tabs.len() == 2
        && matches!(browser.tab().unwrap().state, TabState::Failed(_))));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn editing_a_zip_through_the_browser_reloads_the_members(cx: &mut TestAppContext) {
    edit_archive_through_browser(cx, xt_core::engine::archive::Format::Zip, "zip");
}

#[cfg(debug_assertions)]
#[gpui::test]
fn editing_a_seven_zip_through_the_browser_reloads_the_members(cx: &mut TestAppContext) {
    edit_archive_through_browser(cx, xt_core::engine::archive::Format::SevenZip, "7z");
}

#[cfg(debug_assertions)]
fn edit_archive_through_browser(
    cx: &mut TestAppContext,
    format: xt_core::engine::archive::Format,
    extension: &str,
) {
    use xt_core::engine::{
        cancel::CancelToken,
        job::{Create, Engine, Request, Status},
    };
    let dir = tempfile::tempdir().unwrap();
    let initial = dir.path().join("initial");
    fs::create_dir(&initial).unwrap();
    let old = initial.join("original.txt");
    let replace = initial.join("replace.txt");
    fs::write(&old, "Original contents").unwrap();
    fs::write(&replace, "Old version").unwrap();
    let archive = dir.path().join(format!("Editing.{extension}"));
    Engine::new()
        .run(Request::Create(Create {
            archive: archive.clone(),
            sources: vec![old, replace],
            format: Some(format),
            level: None,
            overwrite: false,
        }))
        .into_outcome()
        .unwrap();
    let replace = dir.path().join("replace.txt");
    fs::write(&replace, "New version").unwrap();
    let added = dir.path().join("new.txt");
    fs::write(&added, "A new file").unwrap();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| {
        Browser::new(vec![archive.clone()], window, cx)
    });
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    wait_for_job_state(&view, cx, |b| {
        b.tab().and_then(|tab| tab.session()).is_some()
    });
    let member = view.read_with(cx, |b, _| {
        b.tab()
            .unwrap()
            .session()
            .unwrap()
            .lookup("original.txt")
            .unwrap()
    });
    let selector = Box::leak(format!("member-{}", member.0).into_boxed_str());
    let start = cx.debug_bounds(selector).unwrap().center();
    let mods = Modifiers::default();
    let moved = start + gpui::point(gpui::px(24.), gpui::px(0.));
    cx.simulate_mouse_down(start, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_move(moved, gpui::MouseButton::Left, mods);
    wait_for_job_state(&view, cx, |b| b.staged_drag().is_some());
    cx.simulate_mouse_up(moved, gpui::MouseButton::Left, mods);
    let list = cx.debug_bounds("files-pane").unwrap().center();
    let drop_files = |cx: &mut VisualTestContext| {
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position: list,
            paths: gpui::ExternalPaths([replace.clone(), added.clone()].into_iter().collect()),
        });
        cx.simulate_event(gpui::FileDropEvent::Submit { position: list });
        cx.run_until_parked();
    };
    let original = fs::read(&archive).unwrap();
    drop_files(cx);
    click_debug(cx, "edit-cancel");
    assert_eq!(fs::read(&archive).unwrap(), original);
    drop_files(cx);
    click_debug(cx, "edit-submit");
    let succeeded = |browser: &Browser| {
        browser.jobs.shown().and_then(|job| job.view.status()) == Some(Status::Succeeded)
            && browser.tab().and_then(|tab| tab.session()).is_some()
    };
    wait_for_job_state(&view, cx, succeeded);
    let select = |cx: &mut VisualTestContext, name: &str| {
        cx.update(|window, app| {
            view.update(app, |browser, cx| {
                browser.dismiss_modal(window, cx);
                let tab = browser.tab().unwrap();
                let member = tab.session().unwrap().lookup(name).unwrap();
                browser.select_row(member, Modifiers::default(), cx);
                browser.list_focus.focus(window, cx);
            })
        });
        cx.run_until_parked();
    };
    select(cx, "original.txt");
    cx.simulate_keystrokes("f2");
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("renamed.txt");
    click_debug(cx, "edit-submit");
    wait_for_job_state(&view, cx, succeeded);
    select(cx, "new.txt");
    cx.simulate_keystrokes("delete");
    click_debug(cx, "edit-submit");
    wait_for_job_state(&view, cx, succeeded);
    view.read_with(cx, |browser, _| {
        let tab = browser.tab().unwrap();
        let session = tab.session().unwrap();
        assert!(session.lookup("renamed.txt").is_some());
        assert!(session.lookup("original.txt").is_none());
        assert!(session.lookup("new.txt").is_none());
        let member = session.lookup("replace.txt").unwrap();
        let entry = tab.view.rows[tab.view.positions[&member]].entry.unwrap();
        assert_eq!(
            session
                .read_small_member(entry, 1024, &CancelToken::new())
                .unwrap()
                .as_deref(),
            Some(b"New version".as_slice())
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn breadcrumb_hides_ancestors_at_narrow_width_and_keeps_them_reachable(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("Weekend archives.tar");
    let parent = "Sorted holiday photos";
    let current = "New photos from our trip";
    let name = format!("{parent}/{current}/album.txt");
    fixture(&archive, &[&name]);
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(vec![archive], window, cx));
    cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
    cx.run_until_parked();
    let (parent_id, current_id) = view.read_with(cx, |browser, _| {
        let session = browser.tab().unwrap().session().unwrap();
        (
            session.lookup(parent).unwrap(),
            session.lookup(&format!("{parent}/{current}")).unwrap(),
        )
    });
    change(&view, cx, |browser, cx| browser.navigate(current_id, cx));
    assert!(
        cx.debug_bounds("crumb-overflow").is_none(),
        "wide location is {:?}, measured {:?}",
        cx.debug_bounds("browse-location"),
        view.read_with(cx, |browser, _| browser.location_width)
    );

    cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(600.)));
    cx.run_until_parked();
    let overflow = cx
        .debug_bounds("crumb-overflow")
        .expect("narrow location has an overflow control");
    let field = cx.debug_bounds("browse-location").unwrap();
    assert!(field.contains(&overflow.center()));
    cx.simulate_click(overflow.center(), Modifiers::default());
    assert_eq!(
        view.read_with(cx, |browser, _| browser.menu),
        Some(Menu::Ancestors(2))
    );
    cx.simulate_keystrokes("enter");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().dir),
        parent_id
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn overflow_tabs_scroll_and_support_pointer_drag_and_middle_close(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = (0..10)
        .map(|i| {
            let path = dir.path().join(format!("Album-{i}.tar"));
            fixture(&path, &["image.jpg"]);
            path
        })
        .collect::<Vec<_>>();
    cx.update(crate::init);
    let (view, cx) = add_browser(cx, |window, cx| Browser::new(paths, window, cx));
    cx.simulate_resize(gpui::size(gpui::px(760.), gpui::px(600.)));
    cx.run_until_parked();
    assert!(
        view.read_with(cx, |browser, _| browser.tab_scroll.offset().x
            < gpui::px(0.))
    );
    cx.simulate_keystrokes("ctrl-pagedown");
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tab().unwrap().name()),
        "Album-0.tar"
    );
    let strip = cx.debug_bounds("archive-tabs").unwrap();
    let tab = cx.debug_bounds("archive-tab-1").unwrap();
    assert!(tab.left() >= strip.left() && tab.right() <= strip.right());

    let first = cx.debug_bounds("archive-tab-1").unwrap().center();
    let third = cx.debug_bounds("archive-tab-3").unwrap().center();
    let mods = Modifiers::default();
    cx.simulate_mouse_down(first, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_move(
        first + gpui::point(gpui::px(18.), gpui::px(0.)),
        gpui::MouseButton::Left,
        mods,
    );
    cx.simulate_mouse_move(third, gpui::MouseButton::Left, mods);
    cx.simulate_mouse_up(third, gpui::MouseButton::Left, mods);
    assert_eq!(
        view.read_with(cx, |browser, _| browser.tabs[2].name()),
        "Album-0.tar"
    );

    let target = cx.debug_bounds("archive-tab-1").unwrap().center();
    cx.simulate_mouse_down(target, gpui::MouseButton::Middle, mods);
    cx.simulate_mouse_up(target, gpui::MouseButton::Middle, mods);
    assert_eq!(view.read_with(cx, |browser, _| browser.tabs.len()), 9);
    assert!(view.read_with(cx, |browser, _| browser.tabs.iter().all(|tab| tab.id != 1)));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn browser_region_sizes_at_artboard_width(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Fixture.tar");
    fixture(&path, &["album/Image.CR3"]);
    cx.update(crate::init);
    for (blackbird, heights) in [
        (false, [48., 28., 41., 41., 29., 28.]),
        (true, [52., 29., 30., 63., 28., 28.]),
    ] {
        if blackbird {
            cx.update(crate::look::use_blackbird);
        }
        let path = path.clone();
        let (_, cx) = add_browser(cx, |window, cx| Browser::new(vec![path], window, cx));
        cx.simulate_resize(gpui::size(gpui::px(1360.), gpui::px(900.)));
        cx.run_until_parked();
        for (selector, height) in [
            "browse-title",
            "archive-menu",
            "archive-tabs",
            "archive-toolbar",
            "file-list-header",
            "archive-status",
        ]
        .into_iter()
        .zip(heights)
        {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert!(
                (f32::from(bounds.size.height) - height).abs() <= 2.,
                "{selector}: {bounds:?}"
            );
        }
        for (selector, width) in [("folders-pane", 220.), ("details-pane", 280.)] {
            let bounds = cx.debug_bounds(selector).expect(selector);
            assert!(
                (f32::from(bounds.size.width) - width).abs() <= 2.,
                "{selector}: {bounds:?}"
            );
        }
    }
}
