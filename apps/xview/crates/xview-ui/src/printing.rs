use std::{
    collections::HashMap,
    fs::File,
    os::fd::AsFd,
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

use futures_lite::StreamExt;
use gpui::{Context, WeakEntity, Window};
use xview_core::{image_edit::ImageEdit, pdf::Request, print::PrintPlan};
use zbus::{
    Connection, Proxy,
    zvariant::{Fd, OwnedObjectPath, OwnedValue, Value},
};

use crate::{Viewer, pdf_client::PdfClient, pdf_view::PdfReader};

gpui::actions!(xview_print, [Print]);

const SERVICE: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
static NEXT_REQUEST: AtomicU32 = AtomicU32::new(0);
type Properties = HashMap<String, OwnedValue>;

impl Viewer {
    pub(super) fn print(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.printing {
            return;
        }
        let Some(entry) = self.entries.get_mut(self.active) else {
            return;
        };
        let path = entry.path.clone();
        let title = entry.name();
        let document = self.pdf.as_ref().map(|pdf| pdf.downgrade());
        let current = self
            .pdf
            .as_ref()
            .map_or(0, |pdf| pdf.read(cx).position().page as u32);
        let edit = entry.edits().current;
        let view = entry.view_index;
        let image = self.picture.is_some();
        if document.is_none() && !image {
            return;
        }
        self.printing = true;
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<(), String> = async {
                let connection = Connection::session()
                    .await
                    .map_err(|error| error.to_string())?;
                let Some(dialog) =
                    portal_request(&connection, &title, document.is_some(), None).await?
                else {
                    return Ok(());
                };
                let spec = plan(&dialog, current)?;
                let token = dialog
                    .get("token")
                    .and_then(|value| u32::try_from(value).ok())
                    .ok_or("The print dialog returned no token")?;
                let same_file = this
                    .update_in(cx, |viewer, _, _| {
                        viewer
                            .entries
                            .get(viewer.active)
                            .is_some_and(|entry| entry.path == path)
                    })
                    .unwrap_or(false);
                if !same_file {
                    return Ok(());
                }
                let file = if let Some(document) = document {
                    document_output(document, spec, cx).await?
                } else {
                    image_output(path, edit, view, spec).await?
                };
                portal_request(&connection, &title, false, Some((&file, token))).await?;
                Ok(())
            }
            .await;
            let _ = this.update_in(cx, |viewer, window, cx| {
                viewer.printing = false;
                viewer.restore_focus(window, cx);
                if let Err(error) = result {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "Could not print the file",
                        Some(&error),
                        &["OK"],
                        cx,
                    ));
                }
            });
        })
        .detach();
    }
}

async fn portal_request(
    connection: &Connection,
    title: &str,
    document: bool,
    job: Option<(&File, u32)>,
) -> Result<Option<Properties>, String> {
    let sender = connection
        .unique_name()
        .ok_or("No session bus address")?
        .trim_start_matches(':')
        .replace('.', "_");
    let sequence = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
    let handle = format!("xview_{}_{sequence}", std::process::id());
    let path = format!("{PATH}/request/{sender}/{handle}");
    let request = Proxy::new(connection, SERVICE, path, "org.freedesktop.portal.Request")
        .await
        .map_err(|error| error.to_string())?;
    let mut responses = request
        .receive_signal("Response")
        .await
        .map_err(|error| error.to_string())?;
    let portal = Proxy::new(connection, SERVICE, PATH, "org.freedesktop.portal.Print")
        .await
        .map_err(|error| error.to_string())?;
    let version: u32 = portal.get_property("version").await.unwrap_or(1);
    let mut options = HashMap::from([
        ("handle_token", Value::from(handle)),
        ("modal", Value::from(true)),
    ]);
    if version >= 3 {
        options.insert("supported_output_file_formats", Value::from(vec!["pdf"]));
    }
    let response: zbus::Result<OwnedObjectPath> = if let Some((file, token)) = job {
        options.insert("token", Value::from(token));
        portal
            .call("Print", &("", title, Fd::from(file.as_fd()), options))
            .await
    } else {
        if version >= 4 {
            options.insert("has_current_page", Value::from(document));
        }
        let empty = HashMap::<&str, Value<'_>>::new();
        portal
            .call("PreparePrint", &("", title, &empty, &empty, options))
            .await
    };
    response.map_err(|error| error.to_string())?;
    let response = responses
        .next()
        .await
        .ok_or("The print dialog disappeared")?;
    let (code, properties): (u32, Properties) = response
        .body()
        .deserialize()
        .map_err(|error| error.to_string())?;
    match code {
        0 => Ok(Some(properties)),
        1 => Ok(None),
        _ => Err("The print portal could not complete its request".into()),
    }
}

fn plan(dialog: &Properties, current: u32) -> Result<PrintPlan, String> {
    let dictionary = |key| {
        dialog
            .get(key)
            .and_then(|value| Properties::try_from(value.try_clone().ok()?).ok())
            .unwrap_or_default()
    };
    let setup = dictionary("page-setup");
    let settings = dictionary("settings");
    let setup_number = |key| setup.get(key).and_then(|value| f64::try_from(value).ok());
    let setting = |key| {
        settings
            .get(key)
            .and_then(|value| <&str>::try_from(value).ok())
    };
    let orientation = setup
        .get("Orientation")
        .and_then(|value| <&str>::try_from(value).ok())
        .or_else(|| setting("orientation"));
    let points = |mm: f64| (mm * 72. / 25.4) as f32;
    let mut paper = [
        points(setup_number("Width").unwrap_or(210.)),
        points(setup_number("Height").unwrap_or(297.)),
    ];
    if matches!(
        orientation,
        Some("landscape" | "reverse_landscape" | "reverse-landscape")
    ) {
        paper.swap(0, 1);
    }
    // One range holding one page, not a list of pages.
    #[allow(clippy::single_range_in_vec_init)]
    let ranges = match setting("print-pages") {
        Some("current") => vec![current..=current],
        Some("ranges") => PrintPlan::parse_ranges(setting("page-ranges").unwrap_or_default())?,
        Some("selection") => return Err("Choose whole pages in the print dialog".into()),
        _ => Vec::new(),
    };
    let odd = match setting("page-set") {
        Some("odd") => Some(true),
        Some("even") => Some(false),
        _ => None,
    };
    Ok(PrintPlan {
        paper,
        margins: ["MarginTop", "MarginRight", "MarginBottom", "MarginLeft"]
            .map(|key| points(setup_number(key).unwrap_or(12.7))),
        scale: setting("scale")
            .and_then(|scale| scale.parse().ok())
            .unwrap_or(100),
        ranges,
        odd,
    })
}

async fn document_output(
    document: WeakEntity<PdfReader>,
    plan: PrintPlan,
    cx: &mut gpui::AsyncWindowContext,
) -> Result<File, String> {
    let response = document
        .update(cx, |pdf, _| pdf.print_request(plan))
        .ok()
        .flatten()
        .ok_or("Wait for the document to finish loading")?;
    receive(response).await
}

async fn image_output(
    path: PathBuf,
    edit: ImageEdit,
    view: u32,
    plan: PrintPlan,
) -> Result<File, String> {
    let worker = PdfClient::new(&path).map_err(|error| error.to_string())?;
    receive(worker.request(Request::PrintImage { plan, edit, view })).await
}

pub(super) async fn receive(
    response: async_channel::Receiver<std::io::Result<crate::pdf_client::Response>>,
) -> Result<File, String> {
    let response = response
        .recv()
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    match response.reply {
        xview_core::pdf::Reply::Error(error) => Err(error),
        _ => response
            .file
            .ok_or_else(|| "The worker did not return a print document".into()),
    }
}
