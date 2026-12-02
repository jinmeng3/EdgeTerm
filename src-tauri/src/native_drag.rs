use std::fmt;
use std::path::Path;

/// Why a native file drag could not be started.
#[derive(Debug)]
pub enum NativeDragError {
    /// This platform cannot promise remote file contents during a drag.
    UnsupportedPlatform,
    /// The requested path could not be resolved to an absolute path.
    Path(std::io::Error),
    /// The platform drag backend failed to start.
    Drag(drag::Error),
    /// The X11 XDND source could not be created or run.
    #[cfg(target_os = "linux")]
    X11(String),
}

impl fmt::Display for NativeDragError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedPlatform => {
                formatter.write_str("native file drag is unsupported on this platform")
            }
            Self::Path(error) => write!(formatter, "could not resolve drag path: {error}"),
            Self::Drag(error) => write!(formatter, "native drag backend failed: {error:?}"),
            #[cfg(target_os = "linux")]
            Self::X11(error) => write!(formatter, "X11 XDND source failed: {error}"),
        }
    }
}

impl std::error::Error for NativeDragError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            _ => None,
        }
    }
}

/// A delayed file drag asks the application to write the remote item at the
/// receiver's requested destination. The receiver must be settled with
/// `finish_remote_file_drag` after the transfer completes.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Debug)]
pub enum RemoteDragEvent {
    Write {
        drag_id: String,
        token: String,
        destination: std::path::PathBuf,
    },
    Ended {
        drag_id: String,
        dropped: bool,
    },
}
pub fn check_file_drag_support(frame: &eframe::Frame) -> Result<(), NativeDragError> {
    #[cfg(target_os = "linux")]
    {
        linux_xdnd::check_support(frame)
    }
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let _ = frame;
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = frame;
        Err(NativeDragError::UnsupportedPlatform)
    }
}

/// Start dragging a local or staged path out of the current eframe window.
/// Staged paths are deliberately left in place after the drag; startup cleanup
/// in `fs_local` owns their lifetime.
pub fn start_file_drag(
    frame: &eframe::Frame,
    path: impl AsRef<Path>,
    is_dir: bool,
) -> Result<(), NativeDragError> {
    check_file_drag_support(frame)?;
    #[cfg(target_os = "linux")]
    {
        linux_xdnd::start(path.as_ref())
    }

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        let path = std::fs::canonicalize(path).map_err(NativeDragError::Path)?;
        let preview = if is_dir {
            drag::Image::Raw(FOLDER_PREVIEW.to_vec())
        } else {
            drag::Image::Raw(FILE_PREVIEW.to_vec())
        };
        drag::start_drag(
            frame,
            drag::DragItem::Files(vec![path]),
            preview,
            |_, _| {},
            drag::Options::default(),
        )
        .map_err(NativeDragError::Drag)
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (frame, path, is_dir);
        Err(NativeDragError::UnsupportedPlatform)
    }
}

#[cfg(target_os = "linux")]
mod linux_xdnd {
    use std::path::Path;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, GrabMode,
        GrabStatus, KeyButMask, PropMode, Window, WindowClass,
    };
    use x11rb::protocol::Event;

    use super::NativeDragError;

    const POLL_INTERVAL: Duration = Duration::from_millis(12);
    const DRAG_TIMEOUT: Duration = Duration::from_secs(120);

    struct Atoms {
        aware: Atom,
        enter: Atom,
        position: Atom,
        status: Atom,
        leave: Atom,
        drop: Atom,
        finished: Atom,
        selection: Atom,
        uri_list: Atom,
        targets: Atom,
        action_copy: Atom,
    }

    pub(super) fn check_support(frame: &eframe::Frame) -> Result<(), NativeDragError> {
        let handle = frame
            .window_handle()
            .map_err(|_| NativeDragError::UnsupportedPlatform)?;
        match handle.as_raw() {
            RawWindowHandle::Xlib(handle) if handle.window != 0 => {}
            RawWindowHandle::Xcb(handle) if handle.window.get() != 0 => {}
            _ => return Err(NativeDragError::UnsupportedPlatform),
        }
        Ok(())
    }

    pub(super) fn start(path: &Path) -> Result<(), NativeDragError> {
        let path = std::fs::canonicalize(path).map_err(NativeDragError::Path)?;
        let uri_list = file_uri(&path);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("edgeterm-xdnd-source".into())
            .spawn(move || {
                if let Err(error) = run_source(uri_list, &ready_tx) {
                    let _ = ready_tx.send(Err(error));
                }
            })
            .map_err(|error| NativeDragError::X11(error.to_string()))?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(NativeDragError::X11(error)),
            Err(error) => Err(NativeDragError::X11(error.to_string())),
        }
    }

    fn run_source(
        uri_list: String,
        ready: &mpsc::SyncSender<Result<(), String>>,
    ) -> Result<(), String> {
        let (connection, screen_num) = x11rb::connect(None).map_err(|error| error.to_string())?;
        let root = connection.setup().roots[screen_num].root;
        let initial_pointer = connection
            .query_pointer(root)
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        if !initial_pointer
            .mask
            .intersects(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3)
        {
            return Err("no mouse button is held for an X11 drag".into());
        }
        let source = connection
            .generate_id()
            .map_err(|error| error.to_string())?;
        connection
            .create_window(
                0,
                source,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_ONLY,
                0,
                &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
            )
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())?;
        let atoms = intern_atoms(&connection)?;
        connection
            .change_property32(PropMode::REPLACE, source, atoms.aware, AtomEnum::ATOM, &[5])
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())?;
        connection
            .map_window(source)
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())?;
        let grab = connection
            .grab_pointer(
                false,
                source,
                EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                x11rb::NONE,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            )
            .map_err(|error| error.to_string())?
            .reply()
            .map_err(|error| error.to_string())?;
        if grab.status != GrabStatus::SUCCESS {
            return Err(format!("X11 pointer grab failed: {:?}", grab.status));
        }
        connection
            .set_selection_owner(source, atoms.selection, x11rb::CURRENT_TIME)
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())?;
        connection.flush().map_err(|error| error.to_string())?;
        let _ = ready.send(Ok(()));

        let started = Instant::now();
        let mut current_target: Option<Window> = None;
        let mut target_version = 0;
        let mut accepted = false;
        let mut saw_button = false;
        let mut last_position = None;
        let mut last_sent = Instant::now() - Duration::from_secs(1);
        let mut dropped = false;

        loop {
            if started.elapsed() > DRAG_TIMEOUT {
                break;
            }
            while let Some(event) = connection
                .poll_for_event()
                .map_err(|error| error.to_string())?
            {
                match event {
                    Event::ClientMessage(message)
                        if message.type_ == atoms.status && message.window == source =>
                    {
                        accepted = message.data.as_data32()[1] & 1 != 0;
                    }
                    Event::ClientMessage(message)
                        if message.type_ == atoms.finished && message.window == source =>
                    {
                        dropped = message.data.as_data32()[1] & 1 != 0;
                        break;
                    }
                    Event::SelectionRequest(request) => {
                        serve_selection(&connection, &atoms, &uri_list, request)
                            .map_err(|error| error.to_string())?;
                    }
                    _ => {}
                }
            }
            if dropped {
                break;
            }
            let pointer = connection
                .query_pointer(root)
                .map_err(|error| error.to_string())?
                .reply()
                .map_err(|error| error.to_string())?;
            let buttons = pointer
                .mask
                .intersects(KeyButMask::BUTTON1 | KeyButMask::BUTTON2 | KeyButMask::BUTTON3);
            saw_button |= buttons;
            let target = aware_target(&connection, pointer.child, atoms.aware)?;
            if target.map(|entry| entry.0) != current_target {
                if let Some(previous) = current_target {
                    send_client(&connection, previous, atoms.leave, [source, 0, 0, 0, 0])?;
                }
                current_target = target.map(|entry| entry.0);
                target_version = target.map_or(0, |entry| entry.1.min(5));
                accepted = false;
                last_position = None;
                if let Some(window) = current_target {
                    send_client(
                        &connection,
                        window,
                        atoms.enter,
                        [source, target_version << 24, atoms.uri_list, 0, 0],
                    )?;
                }
            }
            if let Some(window) = current_target {
                let coords = ((pointer.root_x as u16 as u32) << 16) | pointer.root_y as u16 as u32;
                if last_position != Some(coords) || last_sent.elapsed() >= Duration::from_millis(80)
                {
                    send_client(
                        &connection,
                        window,
                        atoms.position,
                        [source, 0, coords, x11rb::CURRENT_TIME, atoms.action_copy],
                    )?;
                    last_position = Some(coords);
                    last_sent = Instant::now();
                }
            }
            if saw_button && !buttons {
                if let Some(window) = current_target {
                    let status_deadline = Instant::now() + Duration::from_millis(350);
                    while !accepted && Instant::now() < status_deadline {
                        match connection
                            .poll_for_event()
                            .map_err(|error| error.to_string())?
                        {
                            Some(Event::ClientMessage(message))
                                if message.type_ == atoms.status && message.window == source =>
                            {
                                accepted = message.data.as_data32()[1] & 1 != 0;
                            }
                            Some(Event::SelectionRequest(request)) => {
                                serve_selection(&connection, &atoms, &uri_list, request)
                                    .map_err(|error| error.to_string())?;
                            }
                            _ => std::thread::sleep(POLL_INTERVAL),
                        }
                    }
                    if accepted {
                        send_client(
                            &connection,
                            window,
                            atoms.drop,
                            [source, 0, x11rb::CURRENT_TIME, 0, 0],
                        )?;
                        let deadline = Instant::now() + Duration::from_secs(10);
                        while Instant::now() < deadline {
                            match connection
                                .poll_for_event()
                                .map_err(|error| error.to_string())?
                            {
                                Some(Event::ClientMessage(message))
                                    if message.type_ == atoms.finished
                                        && message.window == source =>
                                {
                                    dropped = message.data.as_data32()[1] & 1 != 0;
                                    break;
                                }
                                Some(Event::SelectionRequest(request)) => {
                                    serve_selection(&connection, &atoms, &uri_list, request)
                                        .map_err(|error| error.to_string())?;
                                }
                                _ => std::thread::sleep(POLL_INTERVAL),
                            }
                        }
                    } else {
                        send_client(&connection, window, atoms.leave, [source, 0, 0, 0, 0])?;
                    }
                }
                break;
            }
            connection.flush().map_err(|error| error.to_string())?;
            std::thread::sleep(POLL_INTERVAL);
        }
        if let Some(window) = current_target.filter(|_| !dropped) {
            let _ = send_client(&connection, window, atoms.leave, [source, 0, 0, 0, 0]);
        }
        let _ = connection.ungrab_pointer(x11rb::CURRENT_TIME);
        let _ = connection.set_selection_owner(x11rb::NONE, atoms.selection, x11rb::CURRENT_TIME);
        let _ = connection.destroy_window(source);
        let _ = connection.flush();
        Ok(())
    }
    fn intern_atoms<C: Connection>(connection: &C) -> Result<Atoms, String> {
        fn atom<C: Connection>(connection: &C, name: &[u8]) -> Result<Atom, String> {
            connection
                .intern_atom(false, name)
                .map_err(|error| error.to_string())?
                .reply()
                .map_err(|error| error.to_string())
                .map(|reply| reply.atom)
        }
        Ok(Atoms {
            aware: atom(connection, b"XdndAware")?,
            enter: atom(connection, b"XdndEnter")?,
            position: atom(connection, b"XdndPosition")?,
            status: atom(connection, b"XdndStatus")?,
            leave: atom(connection, b"XdndLeave")?,
            drop: atom(connection, b"XdndDrop")?,
            finished: atom(connection, b"XdndFinished")?,
            selection: atom(connection, b"XdndSelection")?,
            uri_list: atom(connection, b"text/uri-list")?,
            targets: atom(connection, b"TARGETS")?,
            action_copy: atom(connection, b"XdndActionCopy")?,
        })
    }

    fn aware_target<C: Connection>(
        connection: &C,
        mut window: Window,
        aware: Atom,
    ) -> Result<Option<(Window, u32)>, String> {
        while window != x11rb::NONE {
            let property = connection
                .get_property(false, window, aware, AtomEnum::ATOM, 0, 1)
                .map_err(|error| error.to_string())?
                .reply()
                .map_err(|error| error.to_string())?;
            if let Some(version) = property.value32().and_then(|mut values| values.next()) {
                return Ok(Some((window, version)));
            }
            let pointer = connection
                .query_pointer(window)
                .map_err(|error| error.to_string())?
                .reply()
                .map_err(|error| error.to_string())?;
            if pointer.child == x11rb::NONE {
                break;
            }
            window = pointer.child;
        }
        Ok(None)
    }

    fn send_client<C: Connection>(
        connection: &C,
        target: Window,
        kind: Atom,
        data: [u32; 5],
    ) -> Result<(), String> {
        connection
            .send_event(
                false,
                target,
                EventMask::NO_EVENT,
                ClientMessageEvent::new(32, target, kind, data),
            )
            .map_err(|error| error.to_string())?
            .check()
            .map_err(|error| error.to_string())
    }

    fn serve_selection<C: Connection>(
        connection: &C,
        atoms: &Atoms,
        uri_list: &str,
        request: x11rb::protocol::xproto::SelectionRequestEvent,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let property = if request.property == x11rb::NONE {
            request.target
        } else {
            request.property
        };
        let result_property = if request.target == atoms.uri_list {
            connection.change_property8(
                PropMode::REPLACE,
                request.requestor,
                property,
                atoms.uri_list,
                uri_list.as_bytes(),
            )?;
            property
        } else if request.target == atoms.targets {
            connection.change_property32(
                PropMode::REPLACE,
                request.requestor,
                property,
                AtomEnum::ATOM,
                &[atoms.targets, atoms.uri_list],
            )?;
            property
        } else {
            x11rb::NONE
        };
        let notify = x11rb::protocol::xproto::SelectionNotifyEvent::new(
            request.time,
            request.requestor,
            request.selection,
            request.target,
            result_property,
        );
        connection.send_event(false, request.requestor, EventMask::NO_EVENT, notify)?;
        connection.flush()?;
        Ok(())
    }

    fn file_uri(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;

        let path = path.as_os_str().as_bytes();
        let mut uri = String::with_capacity(path.len() + 8);
        uri.push_str("file://");
        for &byte in path {
            if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
                uri.push(byte as char);
            } else {
                uri.push('%');
                uri.push_str(&format!("{byte:02X}"));
            }
        }
        uri.push_str("\r\n");
        uri
    }
}

/// Start an on-demand drag of a remote entry while the pointer is still held.
/// macOS file promises request the data only after a receiving app accepts the
/// drop. Other platforms currently lack a delayed-file provider in `drag` and
/// return `UnsupportedPlatform` without starting a drag.
pub fn start_remote_file_drag(
    frame: &eframe::Frame,
    drag_id: String,
    name: String,
    is_dir: bool,
    events: std::sync::mpsc::Sender<RemoteDragEvent>,
) -> Result<(), NativeDragError> {
    #[cfg(target_os = "macos")]
    {
        macos_promise::start(frame, drag_id, name, is_dir, events)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (frame, drag_id, name, is_dir, events);
        Err(NativeDragError::UnsupportedPlatform)
    }
}

/// Complete a remote write request emitted by `start_remote_file_drag`.
/// Call on the eframe UI thread after the transfer has finished; pass an error
/// to tell the receiving application that the promised file could not be made.
pub fn finish_remote_file_drag(token: &str, error: Option<String>) {
    #[cfg(target_os = "macos")]
    macos_promise::finish(token, error);

    #[cfg(not(target_os = "macos"))]
    let _ = (token, error);
}

/// Cancel a remote drag whose source session closed or whose promise expired.
pub fn cancel_remote_file_drag(drag_id: &str) {
    #[cfg(target_os = "macos")]
    macos_promise::cancel(drag_id);

    #[cfg(not(target_os = "macos"))]
    let _ = drag_id;
}

#[cfg(target_os = "macos")]
mod macos_promise {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::sync::mpsc::Sender;

    use block2::{DynBlock, RcBlock};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{
        NSApp, NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession,
        NSDraggingSource, NSEvent, NSEventModifierFlags, NSEventType, NSFilePromiseProvider,
        NSFilePromiseProviderDelegate, NSImage, NSView,
    };
    use objc2_foundation::{
        NSArray, NSData, NSDictionary, NSError, NSLocalizedDescriptionKey, NSOperationQueue,
        NSPoint, NSRect, NSString,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    use super::{NativeDragError, RemoteDragEvent};

    type Completion = RcBlock<dyn Fn(*mut NSError)>;

    struct PendingWrite {
        drag_id: String,
        completion: Completion,
    }

    struct LiveDrag {
        _source: Retained<PromiseDragSource>,
        _delegate: Retained<PromiseDelegate>,
        pending_writes: usize,
        ended: bool,
        dropped: bool,
    }

    thread_local! {
        static PENDING: RefCell<HashMap<String, PendingWrite>> = RefCell::new(HashMap::new());
        static LIVE_DELEGATES: RefCell<HashMap<String, LiveDrag>> = RefCell::new(HashMap::new());
    }

    struct DelegateIvars {
        drag_id: String,
        name: String,
        events: Sender<RemoteDragEvent>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "EdgeTermNativeFilePromiseDelegate"]
        #[ivars = DelegateIvars]
        struct PromiseDelegate;

        unsafe impl NSObjectProtocol for PromiseDelegate {}

        unsafe impl NSFilePromiseProviderDelegate for PromiseDelegate {
            #[unsafe(method_id(filePromiseProvider:fileNameForType:))]
            fn file_name(
                &self,
                _provider: &NSFilePromiseProvider,
                _file_type: &NSString,
            ) -> Retained<NSString> {
                NSString::from_str(&self.ivars().name)
            }

            #[unsafe(method(filePromiseProvider:writePromiseToURL:completionHandler:))]
            fn write_promise(
                &self,
                _provider: &NSFilePromiseProvider,
                url: &objc2_foundation::NSURL,
                completion: &DynBlock<dyn Fn(*mut NSError)>,
            ) {
                let completion = completion.copy();
                let Some(destination) = url.path().map(|path| path.to_string()) else {
                    fail(&completion, "the drop target named no file path");
                    return;
                };
                let drag_id = self.ivars().drag_id.clone();
                let retained = LIVE_DELEGATES.with(|drags| {
                    let mut drags = drags.borrow_mut();
                    drags
                        .get_mut(&drag_id)
                        .map(|drag| drag.pending_writes += 1)
                        .is_some()
                });
                if !retained {
                    fail(&completion, "the remote drag is no longer active");
                    return;
                }
                let token = uuid::Uuid::new_v4().to_string();
                PENDING.with(|pending| {
                    pending.borrow_mut().insert(
                        token.clone(),
                        PendingWrite {
                            drag_id: drag_id.clone(),
                            completion,
                        },
                    );
                });
                if self
                    .ivars()
                    .events
                    .send(RemoteDragEvent::Write {
                        drag_id,
                        token: token.clone(),
                        destination: destination.into(),
                    })
                    .is_err()
                {
                    // There is no receiver left to perform the write.
                    settle(&token, Some("the file transfer receiver has closed"));
                }
            }

            #[unsafe(method_id(operationQueueForFilePromiseProvider:))]
            fn operation_queue(
                &self,
                _provider: &NSFilePromiseProvider,
            ) -> Retained<NSOperationQueue> {
                NSOperationQueue::mainQueue()
            }
        }
    );

    impl PromiseDelegate {
        fn new(
            drag_id: String,
            name: String,
            events: Sender<RemoteDragEvent>,
            mtm: MainThreadMarker,
        ) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateIvars {
                drag_id,
                name,
                events,
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    struct SourceIvars {
        drag_id: String,
        events: Sender<RemoteDragEvent>,
    }

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "EdgeTermNativePromiseDragSource"]
        #[ivars = SourceIvars]
        struct PromiseDragSource;

        unsafe impl NSObjectProtocol for PromiseDragSource {}

        unsafe impl NSDraggingSource for PromiseDragSource {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn source_operation_mask(
                &self,
                _session: &NSDraggingSession,
                context: NSDraggingContext,
            ) -> NSDragOperation {
                if context == NSDraggingContext::WithinApplication {
                    NSDragOperation::None
                } else {
                    NSDragOperation::Copy
                }
            }

            #[unsafe(method(draggingSession:endedAtPoint:operation:))]
            fn ended(
                &self,
                _session: &NSDraggingSession,
                _point: NSPoint,
                operation: NSDragOperation,
            ) {
                let drag_id = self.ivars().drag_id.clone();
                let dropped = operation != NSDragOperation::None;
                LIVE_DELEGATES.with(|drags| {
                    if let Some(drag) = drags.borrow_mut().get_mut(&drag_id) {
                        drag.ended = true;
                        drag.dropped = dropped;
                    }
                });
                let _ = self.ivars().events.send(RemoteDragEvent::Ended {
                    drag_id: drag_id.clone(),
                    dropped,
                });
                maybe_release(&drag_id);
            }
        }
    );

    impl PromiseDragSource {
        fn new(
            drag_id: String,
            events: Sender<RemoteDragEvent>,
            mtm: MainThreadMarker,
        ) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(SourceIvars { drag_id, events });
            unsafe { msg_send![super(this), init] }
        }
    }

    fn fail(completion: &Completion, message: &str) {
        let description = NSString::from_str(message);
        let user_info = NSDictionary::from_slices(
            &[unsafe { NSLocalizedDescriptionKey }],
            &[&*description as &AnyObject],
        );
        let error = unsafe {
            NSError::errorWithDomain_code_userInfo(
                &NSString::from_str("EdgeTerm"),
                1,
                Some(&user_info),
            )
        };
        completion.call((Retained::as_ptr(&error) as *mut NSError,));
    }

    fn maybe_release(drag_id: &str) {
        let should_release = LIVE_DELEGATES.with(|drags| {
            drags
                .borrow()
                .get(drag_id)
                .is_some_and(|drag| drag.ended && drag.pending_writes == 0 && !drag.dropped)
        });
        if should_release {
            LIVE_DELEGATES.with(|drags| {
                drags.borrow_mut().remove(drag_id);
            });
        }
    }

    fn settle(token: &str, error: Option<String>) {
        let pending = PENDING.with(|pending| pending.borrow_mut().remove(token));
        if let Some(PendingWrite {
            drag_id,
            completion,
        }) = pending
        {
            match error {
                None => completion.call((std::ptr::null_mut(),)),
                Some(message) => fail(&completion, &message),
            }
            LIVE_DELEGATES.with(|drags| {
                if let Some(drag) = drags.borrow_mut().get_mut(&drag_id) {
                    drag.pending_writes = drag.pending_writes.saturating_sub(1);
                }
            });
            maybe_release(&drag_id);
        }
    }

    pub(super) fn finish(token: &str, error: Option<String>) {
        settle(token, error);
    }

    pub(super) fn cancel(drag_id: &str) {
        let tokens: Vec<_> = PENDING.with(|pending| {
            pending
                .borrow()
                .iter()
                .filter_map(|(token, write)| {
                    (write.drag_id.as_str() == drag_id).then(|| token.clone())
                })
                .collect()
        });
        for token in tokens {
            settle(&token, Some("the remote drag was cancelled".into()));
        }
        LIVE_DELEGATES.with(|drags| {
            drags.borrow_mut().remove(drag_id);
        });
    }

    pub(super) fn start(
        frame: &eframe::Frame,
        drag_id: String,
        name: String,
        is_dir: bool,
        events: Sender<RemoteDragEvent>,
    ) -> Result<(), NativeDragError> {
        let handle = frame
            .window_handle()
            .map_err(|_| NativeDragError::UnsupportedPlatform)?;
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            return Err(NativeDragError::UnsupportedPlatform);
        };
        let mtm = MainThreadMarker::new().ok_or(NativeDragError::UnsupportedPlatform)?;
        unsafe {
            let view = &*(appkit.ns_view.as_ptr() as *const NSView);
            let (Some(window), Some(content_view)) =
                (view.window(), view.window().and_then(|w| w.contentView()))
            else {
                return Err(NativeDragError::UnsupportedPlatform);
            };
            let position = window.mouseLocationOutsideOfEventStream();
            let icon = if is_dir {
                super::FOLDER_PREVIEW
            } else {
                super::FILE_PREVIEW
            };
            let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(icon))
                .ok_or(NativeDragError::UnsupportedPlatform)?;
            let size = image.size();
            let frame = NSRect::new(
                NSPoint::new(
                    position.x - size.width / 2.0,
                    position.y - size.height / 2.0,
                ),
                size,
            );
            let file_type = NSString::from_str(if is_dir {
                "public.folder"
            } else {
                "public.data"
            });
            let delegate = PromiseDelegate::new(drag_id.clone(), name, events.clone(), mtm);
            let provider = NSFilePromiseProvider::initWithFileType_delegate(
                NSFilePromiseProvider::alloc(),
                &file_type,
                ProtocolObject::from_ref(&*delegate),
            );
            let item = NSDraggingItem::initWithPasteboardWriter(
                NSDraggingItem::alloc(),
                ProtocolObject::from_ref(&*provider),
            );
            item.setDraggingFrame_contents(frame, Some(&image));
            let timestamp = NSApp(mtm)
                .currentEvent()
                .map(|event| event.timestamp())
                .unwrap_or(0.0);
            let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                NSEventType::LeftMouseDragged, position, NSEventModifierFlags::empty(), timestamp,
                window.windowNumber(), None, 0, 1, 1.0,
            ).ok_or(NativeDragError::UnsupportedPlatform)?;
            let source = PromiseDragSource::new(drag_id.clone(), events.clone(), mtm);
            LIVE_DELEGATES.with(|drags| {
                drags.borrow_mut().insert(
                    drag_id,
                    LiveDrag {
                        _delegate: delegate,
                        _source: source.clone(),
                        pending_writes: 0,
                        ended: false,
                        dropped: false,
                    },
                );
            });
            let _session = content_view.beginDraggingSessionWithItems_event_source(
                &NSArray::from_retained_slice(&[item]),
                &event,
                ProtocolObject::from_ref(&*source),
            );
        }
        Ok(())
    }
}

// Embedded 16x16 PNG previews keep the drag icon stable and independent of the
// dragged file's contents. In particular, directory paths are never decoded
// as image files.
const FOLDER_PREVIEW: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0xf3, 0xff,
    0x61, 0x00, 0x00, 0x00, 0x1e, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60, 0x18, 0x34, 0xe0,
    0xc3, 0x4e, 0x9b, 0xff, 0xb8, 0xf0, 0x30, 0x30, 0x80, 0x28, 0x83, 0x47, 0x0d, 0x18, 0x35, 0x60,
    0x40, 0x01, 0x00, 0xd4, 0x4e, 0x8e, 0xf8, 0xc5, 0xd4, 0x6b, 0xa9, 0x00, 0x00, 0x00, 0x00, 0x49,
    0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

const FILE_PREVIEW: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0xf3, 0xff,
    0x61, 0x00, 0x00, 0x00, 0x2c, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0x60, 0x18, 0x54, 0xe0,
    0xe1, 0xeb, 0xaf, 0xff, 0x89, 0xc1, 0x14, 0x19, 0x40, 0x91, 0x0b, 0x06, 0x87, 0x17, 0x88, 0x32,
    0x20, 0x65, 0xe2, 0x4e, 0xac, 0x78, 0xd4, 0x05, 0xf4, 0x74, 0x01, 0xc5, 0x09, 0x8a, 0xae, 0x00,
    0x00, 0x25, 0xa9, 0xa3, 0x7a, 0xee, 0x82, 0xef, 0xa4, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e,
    0x44, 0xae, 0x42, 0x60, 0x82,
];
