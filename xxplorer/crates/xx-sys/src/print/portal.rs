//! The desktop portal's print dialog: `PreparePrint` shows it and answers with the page set up
//! there and a token; `Print` then sends the document to what was chosen.

use std::collections::HashMap;
use std::io::{Seek, Write};
use std::os::fd::AsFd;
use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{Context as _, bail};
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};

use super::pdf::Page;

const DESTINATION: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const PRINT: &str = "org.freedesktop.portal.Print";

static REQUESTS: AtomicU32 = AtomicU32::new(0);

type Results = HashMap<String, OwnedValue>;

/// Calls `method` and waits for its request's `Response`: `None` when the user cancelled.
fn request(
    connection: &Connection,
    method: &str,
    call: impl FnOnce(&Proxy<'_>, Value<'static>) -> zbus::Result<OwnedObjectPath>,
) -> anyhow::Result<Option<Results>> {
    let sender = connection
        .unique_name()
        .context("no name on the session bus")?
        .trim_start_matches(':')
        .replace('.', "_");
    let token = format!(
        "xxplorer_{}_{}",
        std::process::id(),
        REQUESTS.fetch_add(1, Ordering::Relaxed)
    );
    let path = format!("{PATH}/request/{sender}/{token}");
    // Listen before asking, so a quick answer isn't missed.
    let request = Proxy::new(
        connection,
        DESTINATION,
        path.as_str(),
        "org.freedesktop.portal.Request",
    )?;
    let mut responses = request.receive_signal("Response")?;
    let portal = Proxy::new(connection, DESTINATION, PATH, PRINT)?;
    call(&portal, Value::from(token)).with_context(|| format!("the print portal's {method}"))?;
    let message = responses
        .next()
        .context("the print portal went away without answering")?;
    let (code, results): (u32, Results) = message.body().deserialize()?;
    match code {
        0 => Ok(Some(results)),
        1 => Ok(None),
        _ => bail!("the print portal's {method} failed"),
    }
}

/// Shows the print dialog. `None` when it was cancelled.
pub fn prepare(title: &str) -> anyhow::Result<Option<(u32, Page)>> {
    let connection = Connection::session()?;
    let empty = HashMap::<&str, Value<'_>>::new();
    let Some(results) = request(&connection, "PreparePrint", |portal, token| {
        let options = HashMap::from([("handle_token", token), ("modal", Value::from(true))]);
        portal.call("PreparePrint", &("", title, &empty, &empty, options))
    })?
    else {
        return Ok(None);
    };
    let token = results
        .get("token")
        .and_then(|v| u32::try_from(v).ok())
        .context("the print dialog gave no token")?;
    let setup = results
        .get("page-setup")
        .and_then(|v| Results::try_from(v.try_clone().ok()?).ok())
        .unwrap_or_default();
    Ok(Some((token, page_of(&setup))))
}

/// The page from the dialog's page setup: sizes and margins in millimetres, the size given
/// upright and turned by the orientation. Missing values are A4's.
pub fn page_of(setup: &Results) -> Page {
    let points = |key: &str| {
        let mm = setup.get(key).and_then(|v| f64::try_from(v).ok())?;
        Some((mm * Page::POINTS_PER_MM) as f32)
    };
    let a4 = Page::A4;
    let (width, height) = (
        points("Width").unwrap_or(a4.width),
        points("Height").unwrap_or(a4.height),
    );
    let landscape = setup
        .get("Orientation")
        .and_then(|v| <&str>::try_from(v).ok())
        .is_some_and(|o| o.contains("landscape"));
    let [top, right, bottom, left] = a4.margins;
    Page {
        width: if landscape { width.max(height) } else { width },
        height: if landscape { width.min(height) } else { height },
        margins: [
            points("MarginTop").unwrap_or(top),
            points("MarginRight").unwrap_or(right),
            points("MarginBottom").unwrap_or(bottom),
            points("MarginLeft").unwrap_or(left),
        ],
    }
}

/// Sends the PDF to what the dialog behind `token` chose.
pub fn print(title: &str, token: u32, document: &[u8]) -> anyhow::Result<()> {
    let connection = Connection::session()?;
    let mut file = tempfile::tempfile()?;
    file.write_all(document)?;
    // The portal reads from the descriptor's offset, which it shares with ours.
    file.rewind()?;
    let answered = request(&connection, "Print", |portal, handle| {
        let options = HashMap::from([
            ("handle_token", handle),
            ("token", Value::from(token)),
            ("modal", Value::from(true)),
        ]);
        portal.call("Print", &("", title, Fd::from(file.as_fd()), options))
    })?;
    if answered.is_none() {
        bail!("printing was cancelled");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dialogs_page_setup_becomes_the_page() {
        let setup = Results::from([
            ("Width".to_owned(), OwnedValue::from(215.9)),
            ("Height".to_owned(), OwnedValue::from(279.4)),
            ("MarginTop".to_owned(), OwnedValue::from(10.0)),
            ("MarginLeft".to_owned(), OwnedValue::from(20.0)),
            (
                "Orientation".to_owned(),
                OwnedValue::try_from(Value::from("landscape")).unwrap(),
            ),
        ]);
        let page = page_of(&setup);
        // US Letter, turned: 11 × 8.5 inches.
        assert!((page.width - 792.0).abs() < 0.5 && (page.height - 612.0).abs() < 0.5);
        assert!((page.margins[0] - 28.35).abs() < 0.1, "{:?}", page.margins);
        assert!((page.margins[3] - 56.7).abs() < 0.1, "{:?}", page.margins);
        assert_eq!(page_of(&Results::new()), Page::A4);
    }
}
