//! A remote drag becomes an AppKit file promise only when it leaves the viewer window.

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
    NSDraggingSource, NSEvent, NSEventType, NSFilePromiseProvider, NSFilePromiseProviderDelegate,
    NSImage, NSView,
};
use objc2_foundation::{
    NSArray, NSError, NSFileCoordinator, NSFileCoordinatorWritingOptions, NSObject,
    NSObjectProtocol, NSOperationQueue, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use streetlight_client_core::Client;
use streetlight_proto::transfer::{Action, Contents, Direction, Offer};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

#[derive(Default)]
pub(crate) struct Drag {
    press: Option<(WindowId, Retained<NSEvent>)>,
    pending: Option<mpsc::Receiver<Transfer>>,
    source: Option<Retained<DragSource>>,
}

impl Drag {
    pub fn press(&mut self, id: WindowId) {
        self.cancel_pending();
        self.press = MainThreadMarker::new()
            .and_then(|main| NSApplication::sharedApplication(main).currentEvent())
            .filter(|event| event.r#type() == NSEventType::LeftMouseDown)
            .map(|event| (id, event));
    }

    pub fn cancel_pending(&mut self) {
        self.press = None;
        self.pending = None;
    }

    pub fn begin_claim(&mut self, id: WindowId, client: Arc<Client>, epoch: u64, quiet: bool) {
        if self.pending.is_some()
            || self
                .press
                .as_ref()
                .is_none_or(|(pressed, _)| *pressed != id)
            || self
                .source
                .as_ref()
                .is_some_and(|s| !s.ivars().ivars().done.load(Ordering::Acquire))
            || !client.supports_dragged_file()
            || !client
                .permissions()
                .is_some_and(|p| p.control && p.file_send)
        {
            return;
        }
        let (send, receive) = mpsc::channel();
        self.pending = Some(receive);
        std::thread::spawn(move || {
            for _ in 0..3 {
                match client.claim_dragged_file_at(epoch) {
                    Ok(Some(offer)) => {
                        let _ = send.send(Transfer {
                            client,
                            epoch,
                            offer,
                            quiet,
                            done: AtomicBool::new(false),
                        });
                        return;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(35)),
                    Err(e) => {
                        tracing::debug!(error = %e, "remote file drag claim failed");
                        return;
                    }
                }
            }
        });
    }

    /// Starts the native session on the window thread when a claim arrives and the mouse is held.
    pub fn start_ready(&mut self, window: &Window, release_remote: impl FnOnce()) -> Result<bool> {
        let Some(pending) = &self.pending else {
            return Ok(false);
        };
        let transfer = match pending.try_recv() {
            Ok(transfer) => transfer,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.cancel_pending();
                return Ok(false);
            }
        };
        self.pending = None;
        let Some((id, event)) = self.press.take() else {
            return Ok(false);
        };
        if id != window.id() || NSEvent::pressedMouseButtons() & 1 == 0 {
            return Ok(false);
        }
        let main = MainThreadMarker::new().context("a file drag needs the window thread")?;
        let handle = window.window_handle()?;
        let RawWindowHandle::AppKit(raw) = handle.as_raw() else {
            return Ok(false);
        };
        // Winit keeps the view alive for the lifetime of the borrowed window handle.
        let view = unsafe { raw.ns_view.cast::<NSView>().as_ref() };
        let file_type = match transfer.offer.manifest.contents {
            Contents::File { .. } => "public.data",
            Contents::Folder(_) => "public.folder",
        };
        let writer: Retained<PromiseWriter> =
            unsafe { msg_send![super(PromiseWriter::alloc().set_ivars(transfer)), init] };
        let provider = NSFilePromiseProvider::initWithFileType_delegate(
            NSFilePromiseProvider::alloc(),
            &NSString::from_str(file_type),
            ProtocolObject::from_ref(&*writer),
        );
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            ProtocolObject::from_ref(&*provider),
        );
        let position = view.convertPoint_fromView(event.locationInWindow(), None);
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
            &NSString::from_str("doc"),
            None,
        );
        let frame = NSRect::new(position, NSSize::new(32.0, 32.0));
        // AppKit accepts an NSImage as the drag representation.
        unsafe { item.setDraggingFrame_contents(frame, image.as_deref().map(|i| i.as_ref())) };
        let source: Retained<DragSource> =
            unsafe { msg_send![super(DragSource::alloc(main).set_ivars(writer)), init] };
        let items = NSArray::from_retained_slice(&[item]);
        let delegate: &ProtocolObject<dyn NSDraggingSource> = ProtocolObject::from_ref(&*source);
        // AppKit documents a nil return if it cannot begin a drag.
        let session: Option<Retained<NSDraggingSession>> = unsafe {
            msg_send![view, beginDraggingSessionWithItems: &*items, event: &*event, source: delegate]
        };
        ensure!(session.is_some(), "AppKit did not start the drag session");
        self.source = Some(source);
        release_remote();
        Ok(true)
    }
}

struct Transfer {
    client: Arc<Client>,
    epoch: u64,
    offer: Offer,
    quiet: bool,
    done: AtomicBool,
}

impl Transfer {
    fn cancel(&self) {
        if !self.done.swap(true, Ordering::AcqRel) {
            let (client, epoch, id) = (self.client.clone(), self.epoch, self.offer.id);
            std::thread::spawn(move || {
                let _ = client.transfer_at(
                    epoch,
                    Action::Cancel {
                        direction: Direction::ToViewer,
                        id,
                    },
                );
            });
        }
    }

    fn write(&self, url: &NSURL) -> Result<()> {
        ensure!(
            url.isFileURL(),
            "the local drop did not name a file destination"
        );
        // NSURL's representation is an OS path, including file names outside UTF-8.
        let path = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
        let path = Path::new(std::ffi::OsStr::from_bytes(path.to_bytes()));
        let last_percent = Cell::new(0);
        self.client
            .receive_file_to_at(self.epoch, &self.offer, path, &|_, done, total| {
                if !self.quiet && total >= 8 * 1024 * 1024 {
                    let percent = done.saturating_mul(100) / total;
                    if percent >= last_percent.get() + 10
                        || (percent == 100 && last_percent.get() < 100)
                    {
                        last_percent.set(percent);
                        eprintln!("Receiving {} ({percent}%)", self.offer.manifest.name);
                    }
                }
                !self.done.load(Ordering::Acquire)
            })
    }
}

impl Drop for Transfer {
    fn drop(&mut self) {
        self.cancel();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[ivars = Transfer]
    struct PromiseWriter;

    unsafe impl NSObjectProtocol for PromiseWriter {}

    unsafe impl NSFilePromiseProviderDelegate for PromiseWriter {
        #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
        fn file_name(&self, _: &NSFilePromiseProvider, _: &NSString) -> Retained<NSString> {
            NSString::from_str(&self.ivars().offer.manifest.name)
        }

        #[unsafe(method_id(operationQueueForFilePromiseProvider:))]
        fn operation_queue(&self, _: &NSFilePromiseProvider) -> Retained<NSOperationQueue> {
            NSOperationQueue::new()
        }

        #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
        fn write_file(
            &self,
            _: &NSFilePromiseProvider,
            url: &NSURL,
            completion: &DynBlock<dyn Fn(*mut NSError)>,
        ) {
            let transfer = self.ivars();
            let written = RefCell::new(None);
            let writer = RcBlock::new(|url: NonNull<NSURL>| {
                *written.borrow_mut() = Some(transfer.write(unsafe { url.as_ref() }));
            });
            let mut coordination_error = None;
            NSFileCoordinator::new().coordinateWritingItemAtURL_options_error_byAccessor(
                url,
                NSFileCoordinatorWritingOptions::empty(),
                Some(&mut coordination_error),
                &writer,
            );
            if written.borrow().as_ref().is_some_and(Result::is_ok) && coordination_error.is_none()
            {
                transfer.done.store(true, Ordering::Release);
                completion.call((ptr::null_mut(),));
            } else {
                transfer.cancel();
                let error = coordination_error.unwrap_or_else(|| {
                    let message = written.borrow();
                    let description = NSString::from_str(
                        &message
                            .as_ref()
                            .and_then(|r| r.as_ref().err())
                            .map(|error| format!("{error:#}"))
                            .unwrap_or_else(|| "The file could not be saved".into()),
                    );
                    let description: &objc2::runtime::AnyObject = &description;
                    let details = objc2_foundation::NSDictionary::from_slices(
                        &[unsafe { objc2_foundation::NSLocalizedDescriptionKey }],
                        &[description],
                    );
                    // Cocoa's userInfo dictionary accepts an NSString description.
                    unsafe {
                        NSError::errorWithDomain_code_userInfo(
                            &NSString::from_str("dev.xv.FilePromise"),
                            1,
                            Some(details.as_ref()),
                        )
                    }
                });
                completion.call((Retained::as_ptr(&error).cast_mut(),));
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = objc2::MainThreadOnly]
    #[ivars = Retained<PromiseWriter>]
    struct DragSource;

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn operation(&self, _: &NSDraggingSession, _: NSDraggingContext) -> NSDragOperation {
            NSDragOperation::Copy
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        fn ended(&self, _: &NSDraggingSession, _: NSPoint, operation: NSDragOperation) {
            if !operation.contains(NSDragOperation::Copy) {
                self.ivars().ivars().cancel();
            }
        }
    }
);
