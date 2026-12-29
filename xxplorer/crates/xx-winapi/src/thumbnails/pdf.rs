//! Render a PDF's first page with the Windows PDF API, inside the thumbnail helper.

use std::io;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataReader, IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::System::WinRT::{
    BSOS_DEFAULT, CreateRandomAccessStreamOverStream, RO_INIT_MULTITHREADED, RoInitialize,
    RoUninitialize,
};
use windows::Win32::UI::Shell::SHCreateMemStream;

use crate::openers::failed;

/// The renderer reads only the bytes the caller already opened locally. As with a Shell provider,
/// a timeout leaves the worker for the confined helper process to tear down.
pub fn pdf_page(data: Vec<u8>, max: u32, patience: Duration) -> io::Result<Vec<u8>> {
    if !(1..=4096).contains(&max) || data.len() > u32::MAX as usize {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (done, wait) = channel();
    std::thread::Builder::new()
        .name("pdf-thumbnail".into())
        .spawn(move || {
            let _ = done.send(render(data, max));
        })?;
    wait.recv_timeout(patience).map_err(|error| match error {
        RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
        RecvTimeoutError::Disconnected => io::Error::other("The Windows PDF renderer stopped"),
    })?
}

struct Runtime;

impl Drop for Runtime {
    fn drop(&mut self) {
        // SAFETY: All the WinRT objects were dropped on the thread that initialized WinRT.
        unsafe { RoUninitialize() };
    }
}

fn render(data: Vec<u8>, max: u32) -> io::Result<Vec<u8>> {
    // SAFETY: This is the new worker thread and the guard balances this call.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(failed)?;
    let _runtime = Runtime;
    // SAFETY: The slice fits the API's length field and the returned IStream owns its copy.
    let raw = unsafe { SHCreateMemStream(Some(&data)) }
        .ok_or_else(|| io::Error::other("Could not allocate a PDF stream"))?;
    drop(data);
    // SAFETY: The live IStream supports seeking, and the adapter owns its reference to it.
    let document: IRandomAccessStream =
        unsafe { CreateRandomAccessStreamOverStream(&raw, BSOS_DEFAULT) }.map_err(failed)?;
    let document = PdfDocument::LoadFromStreamAsync(&document)
        .and_then(|op| op.join())
        .map_err(failed)?;
    let page = document.GetPage(0).map_err(failed)?;
    let size = page.Size().map_err(failed)?;
    if !size.Width.is_finite()
        || !size.Height.is_finite()
        || size.Width <= 0.0
        || size.Height <= 0.0
    {
        return Err(io::Error::other("Invalid PDF page size"));
    }
    let scale = (max as f32 / size.Width.max(size.Height)).min(1.0);
    let options = PdfPageRenderOptions::new().map_err(failed)?;
    options
        .SetDestinationWidth((size.Width * scale).round().max(1.0) as u32)
        .map_err(failed)?;
    options
        .SetDestinationHeight((size.Height * scale).round().max(1.0) as u32)
        .map_err(failed)?;
    let output = InMemoryRandomAccessStream::new().map_err(failed)?;
    page.RenderWithOptionsToStreamAsync(&output, &options)
        .and_then(|op| op.join())
        .map_err(failed)?;

    let size = output.Size().map_err(failed)?;
    let limit = u64::from(max).pow(2) * 4 + 1024 * 1024;
    if size == 0 || size > limit {
        return Err(io::Error::other("Invalid PDF thumbnail size"));
    }
    let input = output.GetInputStreamAt(0).map_err(failed)?;
    let reader = DataReader::CreateDataReader(&input).map_err(failed)?;
    if reader
        .LoadAsync(size as u32)
        .and_then(|op| op.join())
        .map_err(failed)?
        != size as u32
    {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut image = vec![0; size as usize];
    reader.ReadBytes(&mut image).map_err(failed)?;
    Ok(image)
}
