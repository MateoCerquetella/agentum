//! The live box on macOS, as the Eardrop app had it: a small window floating over every other one
//! while a call is recorded, showing what is said and the action items as Agentum finds them. The
//! page is Agentum's (`/hooks/eardrop/v2/live/…`); this is only the window around it. The page asks
//! it, through `window.webkit.messageHandlers.recorder`, to be dragged, tucked into a pill, closed,
//! or to open a link in the browser.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBackingStoreType, NSColor, NSEvent, NSFloatingWindowLevel, NSPanel, NSScreen, NSWindowButton,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_foundation::{NSNumber, NSObjectNSKeyValueCoding, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView, WKWebViewConfiguration};

const FULL: NSSize = NSSize::new(400.0, 460.0);
const PILL: NSSize = NSSize::new(210.0, 44.0);
/// Where macOS keeps where the box was left.
const SAVED_AS: &str = "AgentumMeetRecorderLiveBox";
/// How long the box stays after the call is over, with its last words.
const LINGER: Duration = Duration::from_secs(8);

/// Bumped by every `show` and `ended`: a box hidden later only if nothing happened since.
static TURN: AtomicU64 = AtomicU64::new(0);

struct LiveBox {
    panel: Retained<NSPanel>,
    web: Retained<WebView>,
    _handler: Retained<Handler>,
    url: String,
    /// Its size before it was tucked into a pill.
    full: NSSize,
}

thread_local! {
    static BOX: RefCell<Option<LiveBox>> = const { RefCell::new(None) };
}

/// Shows the box for the recording at `url`.
pub fn show(url: &str) {
    if !crate::menubar_mac::running() {
        return;
    }
    TURN.fetch_add(1, Ordering::Relaxed);
    let url = url.to_string();
    DispatchQueue::main().exec_async(move || {
        if let Some(mtm) = MainThreadMarker::new() {
            open(mtm, &url);
        }
    });
}

/// The menu bar's "Show the live box": back, full size, where it was.
pub fn reshow() {
    DispatchQueue::main().exec_async(|| {
        BOX.with(|b| {
            if let Some(b) = b.borrow().as_ref() {
                untuck(b);
                b.panel.orderFrontRegardless();
            }
        });
    });
}

/// The recording stopped: the page says so; the box goes a few seconds later.
pub fn ended() {
    let turn = TURN.fetch_add(1, Ordering::Relaxed) + 1;
    std::thread::spawn(move || {
        std::thread::sleep(LINGER);
        if TURN.load(Ordering::Relaxed) == turn {
            DispatchQueue::main().exec_async(|| BOX.with(|b| b.borrow().as_ref().map(|b| b.panel.orderOut(None))).unwrap_or_default());
        }
    });
}

fn open(mtm: MainThreadMarker, url: &str) {
    BOX.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.as_ref().is_none_or(|b| b.url != url) {
            if let Some(old) = cell.take() {
                old.panel.orderOut(None);
            }
            *cell = make(mtm, url);
        }
        if let Some(b) = cell.as_ref() {
            untuck(b);
            b.panel.orderFrontRegardless();
        }
    });
}

fn make(mtm: MainThreadMarker, url: &str) -> Option<LiveBox> {
    let link = NSURL::URLWithString(&NSString::from_str(url))?;
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), FULL);
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::FullSizeContentView | NSWindowStyleMask::Resizable | NSWindowStyleMask::NonactivatingPanel;
    let panel = NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(mtm), frame, style, NSBackingStoreType::Buffered, false);
    // No title bar to see: the page draws its own header, and is dragged by it.
    panel.setTitlebarAppearsTransparent(true);
    panel.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    for b in [NSWindowButton::CloseButton, NSWindowButton::MiniaturizeButton, NSWindowButton::ZoomButton] {
        if let Some(b) = panel.standardWindowButton(b) {
            b.setHidden(true);
        }
    }
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    // Over every window, on every desktop and next to full-screen calls; it never takes the focus
    // from the call, and stays when another app is in front.
    panel.setLevel(NSFloatingWindowLevel);
    panel.setFloatingPanel(true);
    panel.setBecomesKeyOnlyIfNeeded(true);
    panel.setHidesOnDeactivate(false);
    panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary);
    // SAFETY: the box is kept in `BOX`; closing it only hides it.
    unsafe { panel.setReleasedWhenClosed(false) };
    panel.setContentMinSize(PILL);
    // The top right corner of the screen, the first time; where it was left after that.
    if let Some(screen) = NSScreen::mainScreen(mtm) {
        let area = screen.visibleFrame();
        let at = NSPoint::new(area.origin.x + area.size.width - FULL.width - 16.0, area.origin.y + area.size.height - FULL.height - 16.0);
        panel.setFrame_display_animate(NSRect::new(at, FULL), false, false);
    }
    panel.setFrameAutosaveName(&NSString::from_str(SAVED_AS));

    // SAFETY: a new configuration, set up before the web view is made with it.
    let config = unsafe { WKWebViewConfiguration::new(mtm) };
    let handler = Handler::new(mtm);
    // SAFETY: `handler` is kept as long as the web view (in `BOX`).
    unsafe { config.userContentController().addScriptMessageHandler_name(ProtocolObject::from_ref(&*handler), &NSString::from_str("recorder")) };
    let web = WebView::new(mtm, frame, &config);
    // SAFETY: WKWebView's documented key for a see-through page (the page draws the glass).
    unsafe { web.setValue_forKey(Some(&NSNumber::new_bool(false)), &NSString::from_str("drawsBackground")) };
    web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable);
    // SAFETY: an http(s) link to Agentum's page.
    unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&link)) };
    panel.setContentView(Some(&web));
    let full = if panel.frame().size.height < FULL.height / 2.0 { FULL } else { panel.frame().size };
    Some(LiveBox { panel, web, _handler: handler, url: url.to_string(), full })
}

/// Back to full size, if it was a pill, keeping its top right corner where it is.
fn untuck(b: &LiveBox) {
    if b.panel.frame().size.height < FULL.height / 2.0 {
        resize(b, b.full);
        js(b, "window.setView && window.setView('full')");
    }
}

fn resize(b: &LiveBox, size: NSSize) {
    let f = b.panel.frame();
    let at = NSPoint::new(f.origin.x + f.size.width - size.width, f.origin.y + f.size.height - size.height);
    b.panel.setFrame_display_animate(NSRect::new(at, size), true, true);
}

fn js(b: &LiveBox, code: &str) {
    // SAFETY: no completion handler; the page's own function.
    unsafe { b.web.evaluateJavaScript_completionHandler(&NSString::from_str(code), None) };
}

/// What the page asked for.
fn asked(mtm: MainThreadMarker, what: &str) {
    if let Some(url) = what.strip_prefix("open:") {
        if url.starts_with("http://") || url.starts_with("https://") {
            let _ = std::process::Command::new("open").arg(url).spawn();
        }
        return;
    }
    BOX.with(|cell| {
        let mut cell = cell.borrow_mut();
        let Some(b) = cell.as_mut() else { return };
        match what {
            "drag" => {
                if let Some(e) = NSApplication::sharedApplication(mtm).currentEvent() {
                    b.panel.performWindowDragWithEvent(&e);
                }
            }
            "pill" => {
                let now = b.panel.frame().size;
                if now.height >= FULL.height / 2.0 {
                    b.full = now;
                }
                resize(b, PILL);
            }
            "full" => resize(b, b.full),
            "close" => b.panel.orderOut(None),
            _ => {}
        }
    });
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Handler` doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AgentumMeetRecorderLiveBoxHandler"]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKScriptMessageHandler for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn said(&self, _controller: &WKUserContentController, message: &WKScriptMessage) {
            // SAFETY: read on the main thread, where WebKit calls this.
            let body = unsafe { message.body() };
            if let Ok(text) = body.downcast::<NSString>() {
                asked(self.mtm(), &text.to_string());
            }
        }
    }
);

impl Handler {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }
}

define_class!(
    // SAFETY: WKWebView can be subclassed, and `WebView` doesn't implement `Drop`.
    #[unsafe(super(WKWebView, objc2_app_kit::NSView, objc2_app_kit::NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AgentumMeetRecorderLiveBoxView"]
    struct WebView;

    impl WebView {
        /// The box never takes the focus, so every click on it is a first one: let them all through
        /// (a plain web view would only bring the window forward).
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }
    }
);

impl WebView {
    fn new(mtm: MainThreadMarker, frame: NSRect, config: &WKWebViewConfiguration) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: WKWebView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame, configuration: config] }
    }
}
