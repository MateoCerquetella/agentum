//! The menu bar on macOS (what it shows: `menubar`). AppKit wants the main thread: there `main`
//! runs the app (`run_app`), and every change reaches it through the main queue. While recording,
//! the time next to the icon moves every second; the menu is rebuilt only when what it says changes.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSCellImagePosition, NSColor, NSImage, NSImageSymbolConfiguration, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::NSString;
use tokio::sync::mpsc;

use crate::daemon::{Envelope, Request};
use crate::menubar::{Line, View, lines, rgb, title, url};

/// The app runs on the main thread (`run_app`): only then is there a menu bar to draw in.
static APP: AtomicBool = AtomicBool::new(false);
/// What it shows; `None` until the daemon starts it.
static VIEW: Mutex<Option<View>> = Mutex::new(None);
static CLICKS: OnceLock<mpsc::Sender<Envelope>> = OnceLock::new();
static HUB: OnceLock<String> = OnceLock::new();
const ACTIONS: [&str; 5] = ["record", "stop", "livebox", "meetings", "settings"];

struct Bar {
    item: Retained<NSStatusItem>,
    target: Retained<Target>,
    /// What the menu was built for.
    shown: Option<View>,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

/// Runs `run` on another thread and the app on this one (the main thread): a menu bar icon, no Dock
/// icon. `run` ends the process.
pub fn run_app(run: impl FnOnce() + Send + 'static) -> ! {
    let mtm = MainThreadMarker::new().expect("run_app on the main thread");
    APP.store(true, Ordering::Relaxed);
    std::thread::spawn(run);
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.run();
    std::process::exit(0)
}

/// The app is running (`run_app`): there are windows to show.
pub fn running() -> bool {
    APP.load(Ordering::Relaxed)
}

/// The daemon's menu bar, from now on: clicks come to `tx`, links go to `hub`.
pub fn start(tx: mpsc::Sender<Envelope>, hub: &str) {
    if !APP.load(Ordering::Relaxed) {
        return;
    }
    let _ = CLICKS.set(tx);
    let _ = HUB.set(hub.to_string());
    *VIEW.lock().unwrap() = Some(View::default());
    redraw();
    eprintln!("menu bar: on");
    std::thread::spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(1));
            if VIEW.lock().unwrap().as_ref().is_some_and(|v| v.recording.is_some()) {
                redraw();
            }
        }
    });
}

pub fn update(v: View) {
    {
        let mut cur = VIEW.lock().unwrap();
        if cur.as_ref().is_none_or(|c| *c == v) {
            return;
        }
        *cur = Some(v);
    }
    redraw();
}

fn redraw() {
    DispatchQueue::main().exec_async(|| {
        let (Some(mtm), Some(v)) = (MainThreadMarker::new(), VIEW.lock().unwrap().clone()) else { return };
        draw(mtm, &v);
    });
}

fn draw(mtm: MainThreadMarker, v: &View) {
    BAR.with(|cell| {
        let mut cell = cell.borrow_mut();
        let bar = cell.get_or_insert_with(|| Bar {
            item: NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength),
            target: Target::new(mtm),
            shown: None,
        });
        let now = chrono::Utc::now().timestamp();
        if let Some(button) = bar.item.button(mtm) {
            // Waiting: a template image, which macOS draws black or white to suit the menu bar.
            // Recording: the dot in Agentum's colour (the system's for mono).
            let symbol = match (&v.recording, &v.detected) {
                (Some(_), _) => "record.circle.fill",
                (None, Some(_)) => "mic.fill",
                _ => "mic",
            };
            let mut image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(symbol), Some(&NSString::from_str(crate::APP_NAME)));
            let colour = v.recording.as_ref().and(v.accent.as_deref()).and_then(rgb);
            if let (Some(i), Some([r, g, b])) = (&image, colour) {
                let config = NSImageSymbolConfiguration::configurationWithHierarchicalColor(&NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0));
                image = i.imageWithSymbolConfiguration(&config);
            }
            if let Some(i) = &image {
                i.setTemplate(colour.is_none());
            }
            button.setImage(image.as_deref());
            button.setImagePosition(NSCellImagePosition::ImageLeft);
            button.setTitle(&NSString::from_str(&title(v, now)));
        }
        if bar.shown.as_ref() != Some(v) {
            bar.item.setMenu(Some(&menu(mtm, v, &bar.target)));
            bar.shown = Some(v.clone());
        }
    });
}

fn menu(mtm: MainThreadMarker, v: &View, target: &Target) -> Retained<NSMenu> {
    let since = v
        .recording
        .as_ref()
        .and_then(|(_, at)| chrono::DateTime::from_timestamp(*at, 0))
        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
        .unwrap_or_default();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for line in lines(v, &since) {
        let item = match line {
            Line::Separator => NSMenuItem::separatorItem(mtm),
            Line::Text(text) => {
                let item = new_item(mtm, &text);
                item.setEnabled(false);
                item
            }
            Line::Action(action, label) => {
                let item = new_item(mtm, &label);
                item.setTag(ACTIONS.iter().position(|a| *a == action).unwrap_or(0) as isize);
                // SAFETY: `target` lives as long as the menu bar (kept in `BAR`), and answers `clicked:`.
                unsafe {
                    item.setTarget(Some(target as &AnyObject));
                    item.setAction(Some(sel!(clicked:)));
                }
                item
            }
        };
        menu.addItem(&item);
    }
    menu
}

fn new_item(mtm: MainThreadMarker, title: &str) -> Retained<NSMenuItem> {
    // SAFETY: no action yet; one is set with its target.
    unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), None, &NSString::from_str("")) }
}

fn clicked(action: &str) {
    match action {
        "record" | "stop" => {
            let req = if action == "stop" { Request::Stop } else { Request::Start { title: None } };
            if let Some(tx) = CLICKS.get() {
                let _ = tx.try_send((req, None));
            }
        }
        "livebox" => crate::livebox_mac::reshow(),
        _ => {
            if let Some(link) = HUB.get().and_then(|h| url(h, action)) {
                let _ = std::process::Command::new("open").arg(link).spawn();
            }
        }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Target` doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AgentumMeetRecorderMenuTarget"]
    struct Target;

    impl Target {
        #[unsafe(method(clicked:))]
        fn clicked(&self, sender: &NSMenuItem) {
            clicked(ACTIONS.get(sender.tag() as usize).copied().unwrap_or_default());
        }
    }
);

impl Target {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}
