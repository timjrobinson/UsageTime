//! macOS client: menu bar item, focused-window watcher and upload loop.
//!
//! * `NSWorkspace` announces every change of the frontmost application.
//! * The Accessibility API gives the title of that application's focused
//!   window and announces when it changes; it needs the user's permission
//!   (System Settings > Privacy & Security > Accessibility). Without it only
//!   the application's name is known.
//! * The HID system's time since the last keyboard or mouse event tells when
//!   the user is away. It counts hardware input only, so neither a video
//!   player holding the display awake nor a program posting synthetic events
//!   looks like presence. Nothing announces that it crossed a threshold, so
//!   it is sampled every few seconds, as on X11.
//!
//! Everything runs on the main thread's run loop; state lives in [`APP`].

use crate::Args;
use crate::privacy::{self, Window};
use crate::session::{self, Session, Then};
use crate::tray::{self, Action, Entry};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength, NSWorkspace,
    NSWorkspaceDidActivateApplicationNotification,
};
use objc2_application_services::{AXError, AXIsProcessTrustedWithOptions, AXObserver, AXUIElement, kAXTrustedCheckOptionPrompt};
use objc2_core_foundation::{CFDictionary, CFEqual, CFRetained, CFRunLoop, CFRunLoopSource, CFString, CFType, kCFRunLoopCommonModes};
use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
use objc2_foundation::{NSDictionary, NSNotification, NSNumber, NSOperationQueue, NSString, NSTimer};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, Mutex};

/// The menu's clickable entries; a menu item's tag is an index into this.
const ACTIONS: [Action; 4] = [Action::Stats, Action::Configure, Action::TogglePause, Action::Quit];

/// Private windows are remembered until this many others have been seen.
const MAX_PRIVATE_WINDOWS: usize = 64;

thread_local! {
    /// Main thread only: every callback below runs there.
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

struct App {
    session: Session,
    mtm: MainThreadMarker,
    status_item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    handler: Retained<MenuHandler>,
    /// What the menu bar item currently shows.
    shown: Option<tray::State>,
    /// The frontmost application, and the observer of its windows.
    pid: i32,
    watched: Option<Watched>,
    /// Sticky: Chromium only names a private window on its new-tab page.
    private: Vec<CFRetained<AXUIElement>>,
    idle: bool,
    /// A flush is already scheduled for the latest change.
    flush_soon: bool,
    /// Kept alive for as long as the app runs.
    _observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    _timers: [Retained<NSTimer>; 2],
}

struct Watched {
    observer: CFRetained<AXObserver>,
    source: CFRetained<CFRunLoopSource>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        if let Some(run_loop) = CFRunLoop::main() {
            run_loop.remove_source(Some(&self.source), unsafe { kCFRunLoopCommonModes });
        }
        let _ = &self.observer;
    }
}

enum Exit {
    Quit,
    Restart,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and this type has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "UsageTimeMenuHandler"]
    struct MenuHandler;

    impl MenuHandler {
        #[unsafe(method(picked:))]
        fn picked(&self, sender: &NSMenuItem) {
            if let Some(action) = ACTIONS.get(sender.tag() as usize).copied() {
                dispatch(move |app| app.session.act(action));
            }
        }
    }

    unsafe impl NSObjectProtocol for MenuHandler {}
);

impl MenuHandler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![super(Self::alloc(mtm).set_ivars(())), init] }
    }
}

pub fn run(args: Args) -> Result<(), String> {
    let mtm = MainThreadMarker::new().ok_or("not started on the main thread")?;
    let ns_app = NSApplication::sharedApplication(mtm);
    // A menu bar item only: no Dock icon, no menu of its own.
    ns_app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    // Upload results and the saved settings page come from other threads.
    let notify: session::Notify = Arc::new(|event| {
        let event = Mutex::new(Some(event));
        let block = RcBlock::new(move || {
            if let Some(event) = event.lock().ok().and_then(|mut e| e.take()) {
                dispatch(move |app| app.session.handle(event));
            }
        });
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    });
    let session = Session::start(&args, "macos", notify)?;
    let (idle_timeout, flush_interval) = (session.cfg.idle_timeout_secs as f64, session.cfg.flush_interval_secs as f64);

    if !accessibility_allowed() {
        eprintln!(
            "usagetime-client: not allowed to read window titles yet; only application names are recorded, and private \
             browser windows cannot be told apart. Allow UsageTime under System Settings > Privacy & Security > Accessibility."
        );
    }

    let status_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    if args.tray {
        status_item.setMenu(Some(&menu));
    } else {
        status_item.setVisible(false);
    }

    // The frontmost application changed.
    let activated = RcBlock::new(|_: NonNull<NSNotification>| {
        dispatch(|app| {
            app.refocus();
            Then::Nothing
        })
    });
    let observer = unsafe {
        NSWorkspace::sharedWorkspace().notificationCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidActivateApplicationNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &activated,
        )
    };

    // Keeps the open span growing, and notices sleep and edited settings.
    let flush = RcBlock::new(|_: NonNull<NSTimer>| dispatch(|app| app.session.tick()));
    let flush_timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(flush_interval, true, &flush) };
    flush_timer.setTolerance(flush_interval / 10.0);

    // Samples the time since the last input: see the module comment.
    let sample_every = (idle_timeout / 12.0).clamp(1.0, 15.0);
    let sample = RcBlock::new(move |_: NonNull<NSTimer>| {
        dispatch(move |app| {
            app.sample_idle(idle_timeout);
            Then::Nothing
        })
    });
    let sample_timer = unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(sample_every, true, &sample) };
    sample_timer.setTolerance(sample_every / 4.0);

    let mut app = App {
        session,
        mtm,
        status_item,
        menu,
        handler: MenuHandler::new(mtm),
        shown: None,
        pid: 0,
        watched: None,
        private: Vec::new(),
        idle: false,
        flush_soon: false,
        _observer: observer,
        _timers: [flush_timer, sample_timer],
    };
    app.update_tray();
    app.refocus();
    APP.with(|slot| *slot.borrow_mut() = Some(app));

    // First flush shortly after start so the device shows up right away.
    once_after(3.0, |app| app.session.flush());

    // Does not return: Quit and a restart leave through `leave`. A SIGTERM at
    // logout ends the process as it is; the server then has everything up to
    // the last flush, at most `flush_interval_secs` ago.
    ns_app.run();
    Ok(())
}

/// Run `f` on the app state, then do what the session asks for.
fn dispatch(f: impl FnOnce(&mut App) -> Then) {
    let exit = APP.with(|slot| {
        // Already borrowed only if a callback arrived inside another one.
        let mut slot = slot.try_borrow_mut().ok()?;
        let app = slot.as_mut()?;
        let then = f(app);
        app.then(then)
    });
    if let Some(exit) = exit {
        leave(exit);
    }
}

fn leave(exit: Exit) -> ! {
    if let Some(mut app) = APP.with(|slot| slot.borrow_mut().take()) {
        app.session.shutdown();
        NSStatusBar::systemStatusBar().removeStatusItem(&app.status_item);
        // Dropping the session releases the lock the next process needs.
        drop(app);
    }
    match exit {
        Exit::Quit => std::process::exit(0),
        Exit::Restart => {
            eprintln!("usagetime-client: {}", session::restart());
            std::process::exit(1)
        }
    }
}

fn once_after(secs: f64, f: impl Fn(&mut App) + 'static) {
    let block = RcBlock::new(move |_: NonNull<NSTimer>| {
        dispatch(|app| {
            f(app);
            Then::Nothing
        })
    });
    unsafe { NSTimer::scheduledTimerWithTimeInterval_repeats_block(secs, false, &block) };
}

impl App {
    fn then(&mut self, then: Then) -> Option<Exit> {
        match then {
            Then::Nothing => {}
            Then::UpdateTray => self.update_tray(),
            Then::Refocus => self.refocus(),
            Then::Restart => return Some(Exit::Restart),
            Then::Quit => return Some(Exit::Quit),
        }
        None
    }

    /// Look at what is frontmost and tell the session.
    fn refocus(&mut self) {
        let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            if self.session.set_focus(None) {
                self.flush_soon();
            }
            return;
        };
        let pid = front.processIdentifier();
        let name = front.localizedName().or_else(|| front.bundleIdentifier()).map(|s| s.to_string()).unwrap_or_default();
        if pid != self.pid {
            self.pid = pid;
            self.watched = None;
            self.watched = watch(pid);
        }

        let window = focused_window(pid);
        let title = window.as_ref().and_then(|w| string_attribute(w, "AXTitle")).unwrap_or_default();
        let mut private = false;
        if let Some(window) = window {
            let known = self.private.iter().any(|w| CFEqual(Some(&**w), Some(&*window)));
            if known {
                private = true;
            } else if privacy::opens_private_window(&title) {
                if self.private.len() >= MAX_PRIVATE_WINDOWS {
                    self.private.remove(0);
                }
                self.private.push(window);
                private = true;
            }
        }
        if self.session.set_focus(Some(Window { app: &name, title: &title, private })) {
            self.flush_soon();
        }
    }

    fn sample_idle(&mut self, timeout_secs: f64) {
        // kCGAnyInputEventType
        let since_input = CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::HIDSystemState, CGEventType(u32::MAX));
        let idle = since_input >= timeout_secs;
        if idle != self.idle {
            self.idle = idle;
            // Back-dated to when input stopped, so the timeout counts as away.
            self.session.set_idle(idle, (since_input * 1000.0) as i64);
            self.update_tray();
            self.flush_soon();
        }
    }

    /// Send the change that just happened once it has settled, so the server
    /// sees it within seconds. A burst of changes shares one upload.
    fn flush_soon(&mut self) {
        if self.flush_soon {
            return;
        }
        self.flush_soon = true;
        once_after(self.session.settle_secs() as f64, |app| {
            app.flush_soon = false;
            app.session.flush();
        });
    }

    fn update_tray(&mut self) {
        let state = self.session.tray_state();
        if self.shown.as_ref() == Some(&state) {
            return;
        }
        // SF Symbols, drawn as template images: they follow the menu bar's colours.
        let symbol = match state.status {
            tray::Status::Tracking => "clock.fill",
            tray::Status::Afk => "clock",
            tray::Status::Paused => "pause.circle",
        };
        if let Some(button) = self.status_item.button(self.mtm) {
            let description = NSString::from_str(&format!("UsageTime: {}", state.status_line()));
            match NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(symbol), Some(&description)) {
                Some(image) => button.setImage(Some(&image)),
                None => button.setTitle(&NSString::from_str("UT")),
            }
            button.setToolTip(Some(&description));
        }

        self.menu.removeAllItems();
        for entry in state.menu() {
            let item = match entry {
                Entry::Separator => NSMenuItem::separatorItem(self.mtm),
                Entry::Info(label) => {
                    let item = menu_item(self.mtm, &label, None);
                    item.setEnabled(false);
                    item
                }
                Entry::Item { label, action } => {
                    let item = menu_item(self.mtm, label, Some(sel!(picked:)));
                    unsafe { item.setTarget(Some(&self.handler)) };
                    item.setTag(ACTIONS.iter().position(|a| *a == action).map_or(-1, |i| i as isize));
                    item
                }
            };
            self.menu.addItem(&item);
        }
        self.shown = Some(state);
    }
}

fn menu_item(mtm: MainThreadMarker, title: &str, action: Option<objc2::runtime::Sel>) -> Retained<NSMenuItem> {
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), action, &NSString::from_str("")) }
}

/// Whether we may use the Accessibility API; asks the user once if not.
fn accessibility_allowed() -> bool {
    unsafe {
        // The key is a CFString, toll-free bridged to NSString, as the dictionary is to CFDictionary.
        let key: &NSString = &*(kAXTrustedCheckOptionPrompt as *const CFString).cast();
        let options = NSDictionary::<NSString, NSNumber>::from_slices(&[key], &[&*NSNumber::numberWithBool(true)]);
        let options: &CFDictionary = &*Retained::as_ptr(&options).cast();
        AXIsProcessTrustedWithOptions(Some(options))
    }
}

/// Be told when the application's focused window, or its title, changes.
/// `None` without the Accessibility permission, or if the application is gone.
fn watch(pid: i32) -> Option<Watched> {
    unsafe {
        let mut observer: *mut AXObserver = std::ptr::null_mut();
        if AXObserver::create(pid, Some(window_changed), NonNull::from(&mut observer)) != AXError::Success {
            return None;
        }
        let observer = CFRetained::from_raw(NonNull::new(observer)?);
        let application = AXUIElement::new_application(pid);
        for notification in ["AXFocusedWindowChanged", "AXMainWindowChanged", "AXTitleChanged"] {
            // Fails for the odd application without windows; the others still count.
            let _ = observer.add_notification(&application, &CFString::from_str(notification), std::ptr::null_mut());
        }
        let source = observer.run_loop_source();
        CFRunLoop::main()?.add_source(Some(&source), kCFRunLoopCommonModes);
        Some(Watched { observer, source })
    }
}

unsafe extern "C-unwind" fn window_changed(_: NonNull<AXObserver>, _: NonNull<AXUIElement>, _: NonNull<CFString>, _: *mut c_void) {
    dispatch(|app| {
        app.refocus();
        Then::Nothing
    });
}

fn focused_window(pid: i32) -> Option<CFRetained<AXUIElement>> {
    unsafe {
        let application = AXUIElement::new_application(pid);
        // An application that is busy must not hold up ours for long.
        let _ = application.set_messaging_timeout(0.5);
        attribute(&application, "AXFocusedWindow")?.downcast::<AXUIElement>().ok()
    }
}

fn string_attribute(element: &AXUIElement, name: &str) -> Option<String> {
    Some(attribute(element, name)?.downcast::<CFString>().ok()?.to_string())
}

fn attribute(element: &AXUIElement, name: &str) -> Option<CFRetained<CFType>> {
    unsafe {
        let mut value: *const CFType = std::ptr::null();
        if element.copy_attribute_value(&CFString::from_str(name), NonNull::from(&mut value)) != AXError::Success {
            return None;
        }
        // "Copy": the caller owns the value.
        Some(CFRetained::from_raw(NonNull::new(value.cast_mut())?))
    }
}
