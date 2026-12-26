//! A window: the page, the cover over it until it is on screen, its sign-in and its recovery.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::gdk::{keys::constants as key, ModifierType};
use gtk::glib::{self, ControlFlow, Propagation};
use gtk::prelude::*;
use javascriptcore::ValueExt;
use serde_json::{json, Value};
use webkit2gtk::{
    LoadEvent, NavigationPolicyDecision, NavigationPolicyDecisionExt, NavigationType, NotificationPermissionRequest,
    PermissionRequestExt, PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision, ResponsePolicyDecisionExt,
    SettingsExt, URIRequestExt, URIResponseExt, UserContentInjectedFrames, UserContentManager, UserContentManagerExt,
    UserScript, UserScriptInjectionTime, WebInspectorExt, WebView, WebViewExt,
};

use crate::bridge::{self, Handshake, PageMessage, Reading};
use crate::Shared;

/// The page's handler (`apps/roam/plugins/host-bridge/spec/wire.ts`) and the app's own, for its sign-in script.
const PAGE_HANDLER: &str = "piHost";
const SIGN_IN_HANDLER: &str = "piDesktopSignIn";
const SIGNED_IN_PATH: &str = "/_pi-roam/signed-in";
/// How long a page may stay covered before it is shown as it is.
const SLOW: Duration = Duration::from_secs(8);
const RETRY: Duration = Duration::from_secs(5);
/// How many owner links one sign-in may use (another one asked for elsewhere drops the first).
const LINKS_MAX: u32 = 2;

/// The script world of the app's own handlers. No page and no frame in one (an HTML widget, another site) sees it, so
/// none of them reaches the app.
const WORLD: &str = "pi-roam-desktop";

/// The page's channel (`window.webkit.messageHandlers.piHost`), in the page's own document only: it hands each message
/// to `RELAY` in the app's world, as JSON.
const CHANNEL: &str = r#"
Object.defineProperty(window, "webkit", { configurable: true, value: { messageHandlers: { piHost: {
	postMessage: (message) =>
		void window.dispatchEvent(new CustomEvent("pi-desktop-page", { detail: JSON.stringify(message) })),
} } } });
"#;

/// Hands the page's messages on to the app.
const RELAY: &str = r#"
window.addEventListener("pi-desktop-page", (event) =>
	window.webkit.messageHandlers.piHost.postMessage(String(event.detail)));
"#;

/// Redeems an owner link as Pi Roam's own link page does, in a document of the Pi, and keeps the sign-in it answers.
const REDEEM: &str = r#"
(async ({ link, token, path, handler }) => {
	const say = (outcome) => window.webkit.messageHandlers[handler].postMessage(outcome);
	if (location.pathname !== path) return say("failed");
	try {
		const answer = await fetch(location.origin + link, {
			method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ token }),
			cache: "no-store", redirect: "error", signal: AbortSignal.timeout(10000),
		});
		if (answer.status === 403) return say("refused");
		const signIn = answer.status === 200 ? (await answer.json())?.token : undefined;
		if (typeof signIn !== "string" || signIn === "") return say("failed");
		localStorage.setItem("pi.sign-in", signIn);
		say("kept");
	} catch {
		say("failed");
	}
})
"#;

struct SignIn {
    links: u32,
    /// The document that redeems the link is loaded.
    document: bool,
    link: Option<(String, String)>,
}

struct Window {
    shared: Rc<Shared>,
    window: gtk::ApplicationWindow,
    view: WebView,
    cover: gtk::Box,
    says: gtk::Label,
    spinner: gtk::Spinner,
    again: gtk::Button,
    handshake: RefCell<Handshake>,
    /// The route to show: the page's latest, kept through a sign-in and a recovery.
    route: RefCell<String>,
    sign_in: RefCell<Option<SignIn>>,
    /// Grows with each load the app starts: a timer of an earlier one does nothing.
    load: Cell<u32>,
    crashed: Cell<bool>,
}

/// Opens a window at `address`, a page of the Pi.
pub fn open(shared: &Rc<Shared>, address: &str) {
    let manager = UserContentManager::new();
    let (frames, start) = (UserContentInjectedFrames::TopFrame, UserScriptInjectionTime::Start);
    manager.add_script(&UserScript::new(CHANNEL, frames, start, &[], &[]));
    manager.add_script(&UserScript::for_world(RELAY, frames, start, WORLD, &[], &[]));
    let view = WebView::builder().web_context(&shared.context).user_content_manager(&manager).build();
    if let Some(settings) = WebViewExt::settings(&view) {
        settings.set_enable_developer_extras(true);
        settings.set_javascript_can_access_clipboard(true);
        settings.set_enable_smooth_scrolling(true);
    }
    view.set_zoom_level(shared.remembered.borrow().zoom);

    let spinner = gtk::Spinner::new();
    let says = gtk::Label::builder().wrap(true).max_width_chars(60).justify(gtk::Justification::Center).build();
    let again = gtk::Button::with_label("Try again");
    again.set_halign(gtk::Align::Center);
    let middle = gtk::Box::new(gtk::Orientation::Vertical, 16);
    middle.set_valign(gtk::Align::Center);
    middle.pack_start(&spinner, false, false, 0);
    middle.pack_start(&says, false, false, 0);
    middle.pack_start(&again, false, false, 0);
    let cover = gtk::Box::new(gtk::Orientation::Vertical, 0);
    cover.style_context().add_class("background");
    cover.pack_start(&middle, true, true, 0);

    let overlay = gtk::Overlay::new();
    overlay.add(&view);
    overlay.add_overlay(&cover);
    let window = gtk::ApplicationWindow::builder()
        .application(&shared.app)
        .title("Pi Roam")
        .icon_name(crate::APP_ID)
        .default_width(1280)
        .default_height(860)
        .child(&overlay)
        .build();

    let route = address.strip_prefix(shared.config.url.origin().ascii_serialization().as_str()).unwrap_or("/");
    let this = Rc::new(Window {
        shared: shared.clone(),
        window,
        view,
        cover,
        says,
        spinner,
        again,
        handshake: RefCell::default(),
        route: RefCell::new(route.to_owned()),
        sign_in: RefCell::default(),
        load: Cell::new(0),
        crashed: Cell::new(false),
    });
    connect(&this, &manager);
    this.window.show_all();
    this.show_route();
}

fn connect(this: &Rc<Window>, manager: &UserContentManager) {
    // Handlers hold the window weakly; `connect_destroy` below holds it until the window closes.
    macro_rules! weakly {
        ($this:ident, |$($arg:pat_param),*| $body:expr, else $otherwise:expr) => {{
            let weak = Rc::downgrade(this);
            move |$($arg),*| match weak.upgrade() {
                Some($this) => $body,
                None => $otherwise,
            }
        }};
    }

    manager.connect_script_message_received(
        Some(PAGE_HANDLER),
        weakly!(this, |_, result| {
            let message = result.js_value().map(|value| value.to_str());
            this.page_said(message.and_then(|json| bridge::parse(&json)).unwrap_or(Value::Null));
        }, else ()),
    );
    manager.connect_script_message_received(
        Some(SIGN_IN_HANDLER),
        weakly!(this, |_, result| {
            this.redeemed(result.js_value().map(|value| value.to_str()).as_deref().unwrap_or_default());
        }, else ()),
    );
    for handler in [PAGE_HANDLER, SIGN_IN_HANDLER] {
        manager.register_script_message_handler_in_world(handler, WORLD);
    }

    this.view.connect_load_changed(weakly!(this, |view, event| match event {
        LoadEvent::Started | LoadEvent::Redirected => {
            // The page itself went to another site (a sign-in there): that belongs in the browser.
            let address = view.uri().unwrap_or_default();
            if !this.shared.config.is_own(&address) && address.starts_with("http") {
                view.stop_loading();
                open_outside(&address);
                this.show_route();
            }
        }
        LoadEvent::Committed => {
            this.crashed.set(false);
            if this.sign_in.borrow().is_none() {
                let hello = this.handshake.borrow_mut().commit();
                this.say_hello(hello);
            }
        }
        LoadEvent::Finished => {
            if let Some(sign_in) = this.sign_in.borrow_mut().as_mut() {
                sign_in.document = view.uri().is_some_and(|uri| uri.ends_with(SIGNED_IN_PATH));
            }
            this.redeem();
        }
        _ => {}
    }, else ()));
    this.view.connect_load_failed(weakly!(this, |_, _, _, error| {
        let stopped = error.matches(webkit2gtk::NetworkError::Cancelled)
            || error.matches(webkit2gtk::PolicyError::FrameLoadInterruptedByPolicyChange);
        if !stopped {
            eprintln!("pi-roam-desktop: {error}");
            this.unreachable();
        }
        true
    }, else false));
    this.view.connect_web_process_terminated(weakly!(this, |_, reason| {
        eprintln!("pi-roam-desktop: the page's process ended: {reason:?}");
        if this.crashed.replace(true) {
            this.stopped("The page stopped working.");
        } else {
            this.show_route();
        }
    }, else ()));
    this.view.connect_decide_policy(weakly!(this, |_, decision, kind| this.decide(decision, kind), else false));
    this.view.connect_create(weakly!(this, |_, action| {
        if let Some(address) = action.request().and_then(|request| request.uri()) {
            this.open_link(&address);
        }
        None
    }, else None));
    this.view.connect_permission_request(|_, request| {
        let notifications = request.is::<NotificationPermissionRequest>();
        if notifications {
            request.allow();
        }
        notifications
    });
    this.view.connect_close(weakly!(this, |_| this.window.close(), else ()));

    this.again.connect_clicked(weakly!(this, |_| this.show_route(), else ()));
    this.window.connect_key_press_event(weakly!(this, |_, event| this.key(event), else Propagation::Proceed));
    let kept = this.clone();
    this.window.connect_destroy(move |_| {
        kept.load.set(kept.load.get() + 1);
        kept.shared.remembered.borrow().save();
    });
}

impl Window {
    /// Loads the window's route under the cover.
    fn show_route(self: &Rc<Self>) {
        *self.sign_in.borrow_mut() = None;
        self.handshake.borrow_mut().signed_in();
        self.waiting("");
        self.view.load_uri(&self.shared.config.address(&self.route.borrow()));
        self.after(SLOW, |this| {
            if this.sign_in.borrow().is_none() && this.view.uri().is_some() && !this.view.is_loading() {
                this.cover.hide();
            }
        });
    }

    /// Runs `then` after `time` unless the app started another load meanwhile.
    fn after(self: &Rc<Self>, time: Duration, then: impl Fn(&Rc<Self>) + 'static) {
        let load = self.load.get() + 1;
        self.load.set(load);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(time, move || {
            if let Some(this) = weak.upgrade().filter(|this| this.load.get() == load) {
                then(&this);
            }
            ControlFlow::Break
        });
    }

    fn waiting(&self, says: &str) {
        self.says.set_text(says);
        self.says.set_visible(!says.is_empty());
        self.again.hide();
        self.spinner.show();
        self.spinner.start();
        self.cover.show();
    }

    fn stopped(&self, says: &str) {
        self.load.set(self.load.get() + 1);
        self.waiting(says);
        self.spinner.stop();
        self.spinner.hide();
        self.again.show();
    }

    /// The Pi can't be reached (a laptop just woke, the server restarts): the app keeps trying.
    fn unreachable(self: &Rc<Self>) {
        *self.sign_in.borrow_mut() = None;
        let host = self.shared.config.url.host_str().unwrap_or_default().to_owned();
        self.stopped(&format!("Pi isn't reachable at {host}. Trying again every few seconds."));
        self.after(RETRY, Self::show_route);
    }

    fn page_said(self: &Rc<Self>, message: Value) {
        let own = self.view.uri().is_some_and(|uri| self.shared.config.is_own(&uri));
        if !own || self.sign_in.borrow().is_some() {
            return;
        }
        let reading = bridge::read_page_message(message);
        if let Reading::Report(why) = &reading {
            eprintln!("pi-roam-desktop: a malformed message from the page: {why}");
        }
        let hello = self.handshake.borrow_mut().page(&reading);
        self.say_hello(hello);
        if let Reading::Take(PageMessage::Route { key, title }) = &reading {
            self.window.set_title(if title.is_empty() { "Pi Roam" } else { title });
            if bridge::is_route_key(key) {
                self.route.replace(key.clone());
                self.shared.remembered.borrow_mut().route.clone_from(key);
                self.shared.remembered.borrow().save();
            }
        }
        if self.handshake.borrow().signed_out() {
            self.start_sign_in();
        } else if !self.handshake.borrow().covered() && self.cover.is_visible() {
            self.cover.hide();
            self.view.grab_focus();
        }
    }

    fn say_hello(&self, sequence: Option<u64>) {
        let Some(sequence) = sequence else { return };
        self.run(
            &format!("window.dispatchEvent(new CustomEvent('pi-host', {{ detail: {} }}));", bridge::hello(sequence)),
            None,
        );
    }

    /// Runs `script` in the page's document, in the page's world or in `world`, only while it is the Pi's.
    fn run(&self, script: &str, world: Option<&str>) {
        let origin = self.shared.config.url.origin().ascii_serialization();
        let script = format!("if (location.origin === {}) {{ {script} }}", json!(origin));
        self.view.evaluate_javascript(&script, world, None, gtk::gio::Cancellable::NONE, |ran| {
            if let Err(error) = ran {
                // A script's value that has no GLib type is no failure of the script.
                if !error.matches(webkit2gtk::JavascriptError::InvalidResult) {
                    eprintln!("pi-roam-desktop: a script in the page failed: {}", error.message());
                }
            }
        });
    }

    fn start_sign_in(self: &Rc<Self>) {
        if self.sign_in.borrow().is_some() {
            return;
        }
        *self.sign_in.borrow_mut() = Some(SignIn { links: 0, document: false, link: None });
        self.load.set(self.load.get() + 1);
        self.waiting("Signing in…");
        // A document of the Pi's origin that runs no page: its storage is where the sign-in is kept.
        let address = self.shared.config.url.join(SIGNED_IN_PATH).expect("a constant path");
        self.view.load_uri(address.as_str());
        self.ask_for_link();
    }

    fn ask_for_link(self: &Rc<Self>) {
        if let Some(sign_in) = self.sign_in.borrow_mut().as_mut() {
            sign_in.links += 1;
        }
        let config = self.shared.config.clone();
        let asked = gtk::gio::spawn_blocking(move || config.owner_link());
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let link = asked.await.unwrap_or_else(|_| Err("Asking for an owner link failed.".to_owned()));
            let Some(this) = weak.upgrade() else { return };
            if this.sign_in.borrow().is_none() {
                return;
            }
            match link {
                Ok(link) => {
                    if let Some(sign_in) = this.sign_in.borrow_mut().as_mut() {
                        sign_in.link = Some(link);
                    }
                    this.redeem();
                }
                Err(why) => this.stopped(&format!("Couldn't sign in. {why}")),
            }
        });
    }

    /// Redeems the owner link once both it and the document are there.
    fn redeem(&self) {
        let link = match self.sign_in.borrow_mut().as_mut() {
            Some(sign_in) if sign_in.document => sign_in.link.take(),
            _ => None,
        };
        if let Some((link, token)) = link {
            let given = json!({ "link": link, "token": token, "path": SIGNED_IN_PATH, "handler": SIGN_IN_HANDLER });
            self.run(&format!("({REDEEM})({given});"), Some(WORLD));
        }
    }

    fn redeemed(self: &Rc<Self>, outcome: &str) {
        let Some(links) = self.sign_in.borrow().as_ref().map(|sign_in| sign_in.links) else { return };
        match outcome {
            "kept" => self.show_route(),
            "refused" if links < LINKS_MAX => self.ask_for_link(),
            _ => self.stopped("Couldn't sign in. The Pi did not take the owner link."),
        }
    }

    fn decide(&self, decision: &webkit2gtk::PolicyDecision, kind: PolicyDecisionType) -> bool {
        match kind {
            PolicyDecisionType::NavigationAction => {
                let Some(navigation) = decision.downcast_ref::<NavigationPolicyDecision>() else { return false };
                let Some(action) = navigation.navigation_action() else { return false };
                let address = action.request().and_then(|request| request.uri()).unwrap_or_default();
                let leaves = action.navigation_type() == NavigationType::LinkClicked
                    && opens_outside(&address)
                    && !self.shared.config.is_own(&address);
                if leaves {
                    open_outside(&address);
                    decision.ignore();
                }
                leaves
            }
            PolicyDecisionType::Response => {
                let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else { return false };
                let attached =
                    response.response().and_then(|response| response.http_headers()).is_some_and(|headers| {
                        headers.one("Content-Disposition").is_some_and(|value| value.trim().starts_with("attachment"))
                    });
                let download = attached || !response.is_mime_type_supported();
                if download {
                    decision.download();
                }
                download
            }
            _ => false,
        }
    }

    /// A link that asked for a window of its own.
    fn open_link(&self, address: &str) {
        if self.shared.config.is_own(address) {
            open(&self.shared, address);
        } else if opens_outside(address) {
            open_outside(address);
        }
    }

    /// The app's few keys: none a terminal in the page uses.
    fn key(self: &Rc<Self>, event: &gtk::gdk::EventKey) -> Propagation {
        let held = event.state() & gtk::accelerator_get_default_mod_mask();
        let control = held.contains(ModifierType::CONTROL_MASK) && !held.contains(ModifierType::MOD1_MASK);
        let shift = held.contains(ModifierType::SHIFT_MASK);
        match event.keyval() {
            key::F11 if held.is_empty() => {
                let full = self.window.window().is_some_and(|w| w.state().contains(gtk::gdk::WindowState::FULLSCREEN));
                if full {
                    self.window.unfullscreen()
                } else {
                    self.window.fullscreen()
                }
            }
            key::plus | key::equal | key::KP_Add if control => self.zoom(self.view.zoom_level() + 0.1),
            key::minus | key::KP_Subtract if control && !shift => self.zoom(self.view.zoom_level() - 0.1),
            key::_0 | key::KP_0 if control && !shift => self.zoom(1.0),
            key::R if control && shift => self.show_route(),
            key::N if control && shift => open(&self.shared, &self.shared.config.address("/")),
            key::I if control && shift => {
                if let Some(inspector) = self.view.inspector() {
                    inspector.show();
                }
            }
            _ => return Propagation::Proceed,
        }
        Propagation::Stop
    }

    fn zoom(&self, level: f64) {
        let level = level.clamp(0.5, 3.0);
        self.view.set_zoom_level(level);
        self.shared.remembered.borrow_mut().zoom = level;
        self.shared.remembered.borrow().save();
    }
}

fn opens_outside(address: &str) -> bool {
    ["http://", "https://", "mailto:"].iter().any(|scheme| address.starts_with(scheme))
}

/// Opens `address` in the desktop's browser.
fn open_outside(address: &str) {
    if let Err(error) = gtk::gio::AppInfo::launch_default_for_uri(address, gtk::gio::AppLaunchContext::NONE) {
        eprintln!("pi-roam-desktop: couldn't open a link: {error}");
    }
}
