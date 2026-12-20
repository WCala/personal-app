//! The view of a site on Linux (`site.rs`): a GTK window with its own bar and a WebKitGTK view
//! with its own data, network process and sandbox. Nothing of the app goes into the page: no
//! script, no message handler, no reading of what it shows.
//!
//! WebKitGTK tells whether a navigation is of the main page only when the answer comes
//! (`is_main_frame_main_resource`): a request to another site may therefore leave, but its page
//! never shows. The main page is never guessed from the order of the events.

use crate::site::{End, Opening, Press};
use crate::state::AppState;
use gtk::glib::{self, clone, Propagation};
use gtk::prelude::*;
use gtk::{gdk, pango};
use personal_core::site::{decide, Rules, Verdict};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::OnceLock;
use tauri::{AppHandle, Manager};
use webkit2gtk::{
    AuthenticationRequestExt, BackForwardListExt, CookieManagerExt, CookiePersistentStorage, DownloadExt, FileChooserRequestExt, LoadEvent, NavigationPolicyDecision,
    NavigationPolicyDecisionExt, NavigationType, NetworkError, PermissionRequestExt, PolicyDecision, PolicyDecisionExt, PolicyDecisionType, PolicyError,
    ResponsePolicyDecision, ResponsePolicyDecisionExt, ScriptDialogType, SettingsExt, URIRequestExt, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager, WebsiteDataManagerExt,
};

/// How many times in a row `http:` may be taken back to `https:` before the site counts as
/// one that does not load.
const MAX_UPGRADES: u8 = 5;

thread_local! {
    /// The open view; GTK lives on the main thread only.
    static VIEW: RefCell<Option<Rc<View>>> = const { RefCell::new(None) };
}

/// Whether WebKitGTK can keep a site in its sandbox here. WebKitGTK does not say so: where it
/// cannot (a container, Flatpak, Snap, the variable that turns the sandbox off) it starts
/// without one, and without `bwrap` it ends the whole app. So this asks first, once.
pub async fn available(_: &AppHandle) -> bool {
    static SANDBOX: OnceLock<bool> = OnceLock::new();
    *SANDBOX.get_or_init(|| {
        let contained = ["/.flatpak-info", "/run/.containerenv", "/.dockerenv"].iter().any(|f| Path::new(f).exists())
            || ["SNAP", "WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS"].iter().any(|v| std::env::var_os(v).is_some());
        let runs = |program: &str, args: &[&str]| {
            Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
        };
        !contained
            && runs("/usr/bin/bwrap", &["--ro-bind", "/", "/", "--proc", "/proc", "--dev", "/dev", "--unshare-all", "/usr/bin/true"])
            && runs("/usr/bin/xdg-dbus-proxy", &["--version"])
    })
}

pub async fn last_press(_: &AppHandle) -> Option<Press> {
    crate::press::last()
}

pub async fn open(app: &AppHandle, opening: Opening) -> End {
    let (send, mut end) = tauri::async_runtime::channel(1);
    let handle = app.clone();
    let shown = app.run_on_main_thread(move || {
        // The skill may have been closed meanwhile: `skill_open` runs on this thread too.
        if handle.state::<AppState>().open_skill.is_open(&opening.skill_id) {
            View::show(&handle, opening, move |end| {
                let _ = send.try_send(end);
            });
        }
    });
    if shown.is_err() {
        return End::Failed;
    }
    // Without a view the sender is gone, and the wait ends.
    end.recv().await.unwrap_or(End::Failed)
}

/// Closes the view, if one is open: the skill is gone, or the app's page is reloading.
pub fn close(_: &AppHandle) {
    glib::MainContext::default().invoke(|| {
        let view = VIEW.with(|v| v.borrow().clone());
        if let Some(view) = view {
            view.end(End::Failed);
        }
    });
}

/// Removes the folder of the sites, with no view open. It is moved aside first, so that a
/// process of the last view still closing writes into what is being removed, not into the
/// folder of the next one.
pub async fn clear(_: &AppHandle, dir: &Path) -> std::io::Result<()> {
    let old = dir.with_extension("old");
    let remove = |d: &Path| if d.exists() { std::fs::remove_dir_all(d) } else { Ok(()) };
    remove(&old)?;
    if dir.exists() {
        std::fs::rename(dir, &old)?;
    }
    remove(&old)
}

struct View {
    window: gtk::Window,
    web: WebView,
    pages: gtk::Stack,
    back: gtk::Button,
    rules: Rules,
    /// The user has touched or typed in the page: only from then on a pick counts.
    touched: Cell<bool>,
    upgrades: Cell<u8>,
    /// The address «Riprova» opens.
    failed: RefCell<String>,
    done: RefCell<Option<Box<dyn FnOnce(End)>>>,
}

impl View {
    fn show(app: &AppHandle, o: Opening, done: impl FnOnce(End) + 'static) {
        let web = match web_view(&o.dir) {
            Ok(web) => web,
            Err(e) => {
                eprintln!("[site] view not opened: {e}");
                return done(End::Failed);
            }
        };
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title(&format!("{}, aperto da {}", o.rules.domain, o.skill_name));
        window.set_default_size(480, 760);
        if let Some(main) = app.get_webview_window("main").and_then(|w| w.gtk_window().ok()) {
            window.set_transient_for(Some(&main));
        }
        let bar = Bar::new(&o);
        let (problem, retry) = problem();
        let pages = gtk::Stack::new();
        pages.add_named(&web, "page");
        pages.add_named(&problem, "problem");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        column.pack_start(&bar.row, false, false, 0);
        column.pack_start(&bar.progress, false, false, 0);
        column.pack_start(&pages, true, true, 0);
        window.add(&column);

        let view = Rc::new(View {
            window,
            web,
            pages,
            back: bar.back,
            rules: o.rules,
            touched: Cell::new(false),
            upgrades: Cell::new(0),
            failed: RefCell::new(String::new()),
            done: RefCell::new(Some(Box::new(done))),
        });
        view.connect_window(&bar.close, &retry);
        view.connect_page(&bar.progress);
        view.web.load_uri(&o.url);
        view.window.show_all();
        view.web.grab_focus();
        VIEW.with(|v| *v.borrow_mut() = Some(view));
    }

    /// The view is over: its end goes back once, and the window closes.
    fn end(&self, end: End) {
        let Some(done) = self.done.take() else { return };
        done(end);
        self.web.stop_loading();
        self.window.hide();
        // Out of the signal of WebKitGTK that may have brought here.
        glib::idle_add_local_once(|| {
            if let Some(view) = VIEW.take() {
                view.window.close();
            }
        });
    }

    /// An address of the main page, before it shows or as it changes: whether it may stay.
    fn admit(&self, address: &str) -> bool {
        match decide(address, &self.rules, self.touched.get()) {
            Verdict::Stay => true,
            Verdict::Left => {
                self.end(End::Left);
                false
            }
            Verdict::Pick(_) => {
                self.end(End::Picked(address.into()));
                false
            }
            Verdict::Upgrade(https) => {
                self.upgrade(https);
                false
            }
            Verdict::Ignore => false,
        }
    }

    fn upgrade(&self, https: String) {
        let times = self.upgrades.get() + 1;
        self.upgrades.set(times);
        if times > MAX_UPGRADES {
            return self.show_problem(&https);
        }
        let web = self.web.clone();
        glib::idle_add_local_once(move || web.load_uri(&https));
    }

    /// A window the site wants to open: in this view when the user asked for it and it is of the
    /// same site, otherwise not at all.
    fn new_window(&self, address: &str, gesture: bool) {
        if !gesture {
            return;
        }
        // Also without a touch of the view: a screen reader.
        self.touched.set(true);
        if decide(address, &self.rules, true) != Verdict::Left && self.admit(address) {
            self.web.load_uri(address);
        }
    }

    fn show_problem(&self, address: &str) {
        self.failed.replace(address.into());
        self.pages.set_visible_child_name("problem");
        self.show_back();
    }

    /// The page the user comes from is still there under the problem of one that did not load.
    fn page_under_problem(&self) -> bool {
        self.pages.visible_child_name().as_deref() == Some("problem") && self.web.back_forward_list().is_some_and(|l| l.current_item().is_some())
    }

    fn show_back(&self) {
        self.back.set_sensitive(self.web.can_go_back() || self.page_under_problem());
    }

    /// «Pagina precedente».
    fn go_back(&self) {
        if self.page_under_problem() {
            self.pages.set_visible_child_name("page");
            self.show_back();
            self.web.grab_focus();
        } else if self.web.can_go_back() {
            self.web.go_back();
        }
    }

    fn connect_window(self: &Rc<Self>, close: &gtk::Button, retry: &gtk::Button) {
        close.connect_clicked(clone!(@weak self as v => move |_| v.end(End::Button)));
        self.back.connect_clicked(clone!(@weak self as v => move |_| v.go_back()));
        retry.connect_clicked(clone!(@weak self as v => move |_| {
            v.upgrades.set(0);
            v.pages.set_visible_child_name("page");
            let address = v.failed.borrow().clone();
            v.web.load_uri(&address);
        }));
        self.window.connect_delete_event(clone!(@weak self as v => @default-return Propagation::Proceed, move |_, _| {
            // The window's own close button: `end` closes the window when it is ready to go.
            let first = v.done.borrow().is_some();
            v.end(End::Button);
            if first { Propagation::Stop } else { Propagation::Proceed }
        }));
        // Before the page: a site cannot take these keys.
        self.window.connect_key_press_event(clone!(@weak self as v => @default-return Propagation::Proceed, move |_, key| {
            let pressed = key.state() & gtk::accelerator_get_default_mod_mask();
            if pressed == gdk::ModifierType::CONTROL_MASK && matches!(key.keyval(), gdk::keys::constants::w | gdk::keys::constants::W) {
                v.end(End::Button);
                return Propagation::Stop;
            }
            if pressed == gdk::ModifierType::MOD1_MASK && key.keyval() == gdk::keys::constants::Left {
                v.go_back();
                return Propagation::Stop;
            }
            Propagation::Proceed
        }));
        self.web.connect_button_press_event(clone!(@weak self as v => @default-return Propagation::Proceed, move |_, _| v.touch()));
        self.web.connect_key_press_event(clone!(@weak self as v => @default-return Propagation::Proceed, move |_, _| v.touch()));
        self.web.connect_touch_event(clone!(@weak self as v => @default-return Propagation::Proceed, move |_, _| v.touch()));
    }

    fn touch(&self) -> Propagation {
        self.touched.set(true);
        Propagation::Proceed
    }

    fn connect_page(self: &Rc<Self>, progress: &gtk::ProgressBar) {
        let web = &self.web;
        web.connect_decide_policy(clone!(@weak self as v => @default-return true, move |_, decision, kind| v.policy(decision, kind)));
        web.connect_create(clone!(@weak self as v => @default-return None, move |_, action| {
            let address = action.request().and_then(|r| r.uri()).unwrap_or_default();
            v.new_window(&address, action.is_user_gesture());
            None
        }));
        // `history.pushState` and the like change the address without a request.
        web.connect_uri_notify(clone!(@weak self as v => move |web| {
            v.show_back();
            if let Some(address) = web.uri() {
                v.admit(&address);
            }
        }));
        web.connect_load_changed(clone!(@weak self as v => move |_, event| {
            v.show_back();
            match event {
                LoadEvent::Started => v.pages.set_visible_child_name("page"),
                LoadEvent::Committed => v.upgrades.set(0),
                _ => {}
            }
        }));
        web.connect_load_failed(clone!(@weak self as v => @default-return true, move |_, _, address, error| {
            // What the rule itself stopped, or a page left for another one.
            if !error.matches(PolicyError::FrameLoadInterruptedByPolicyChange) && !error.matches(NetworkError::Cancelled) {
                v.show_problem(address);
            }
            true
        }));
        web.connect_load_failed_with_tls_errors(clone!(@weak self as v => @default-return true, move |_, address, _, _| {
            v.show_problem(address);
            true
        }));
        web.connect_web_process_terminated(clone!(@weak self as v => move |_, _| v.end(End::Failed)));
        web.connect_estimated_load_progress_notify(clone!(@weak progress => move |web| {
            let done = web.estimated_load_progress();
            progress.set_fraction(if done < 1.0 { done } else { 0.0 });
        }));

        web.connect_permission_request(|_, request| {
            request.deny();
            true
        });
        web.connect_run_file_chooser(|_, request| {
            request.cancel();
            true
        });
        web.connect_authenticate(|_, request| {
            request.cancel();
            true
        });
        web.connect_script_dialog(|_, dialog| {
            // «Leave this page?» gets a yes: a site does not keep the user in.
            if dialog.dialog_type() == ScriptDialogType::BeforeUnloadConfirm {
                dialog.confirm_set_confirmed(true);
            }
            true
        });
        web.connect_context_menu(|_, _, _, _| true);
        web.connect_print(|_, _| true);
        web.connect_show_notification(|_, _| true);
        web.connect_enter_fullscreen(|_| true);
    }

    /// `true`: decided here. `false`: WebKitGTK goes on.
    fn policy(&self, decision: &PolicyDecision, kind: PolicyDecisionType) -> bool {
        let refuse = || {
            decision.ignore();
            true
        };
        if let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() {
            let address = response.request().and_then(|r| r.uri()).unwrap_or_default();
            let admitted = !response.is_main_frame_main_resource() || self.admit(&address);
            // What the view cannot show would become a download.
            return if admitted && response.is_mime_type_supported() { false } else { refuse() };
        }
        let Some(mut action) = decision.downcast_ref::<NavigationPolicyDecision>().and_then(|d| d.navigation_action()) else { return refuse() };
        let address = action.request().and_then(|r| r.uri()).unwrap_or_default();
        if kind == PolicyDecisionType::NewWindowAction {
            self.new_window(&address, action.is_user_gesture());
            return refuse();
        }
        // A screen reader clicks a link without touching the view. Where the site sends the page
        // by itself is never a touch.
        let clicked = action.is_user_gesture() && action.navigation_type() == NavigationType::LinkClicked && !action.is_redirect();
        if clicked {
            self.touched.set(true);
        }
        match decide(&address, &self.rules, self.touched.get()) {
            // Frames need these (captchas, cookie notices); other apps' schemes go nowhere.
            Verdict::Ignore => if ["about:", "blob:", "data:"].iter().any(|s| address.starts_with(s)) { false } else { refuse() },
            // A link the user touched: the pick goes back before any request, and nothing of an
            // `http:` address goes out in clear.
            Verdict::Pick(_) | Verdict::Upgrade(_) if clicked => {
                self.admit(&address);
                refuse()
            }
            _ => false,
        }
    }
}

fn web_view(dir: &Path) -> std::io::Result<WebView> {
    let (data, cache) = (dir.join("data"), dir.join("cache"));
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&cache)?;
    let manager = WebsiteDataManager::builder().base_data_directory(data.to_string_lossy()).base_cache_directory(cache.to_string_lossy()).build();
    if let Some(cookies) = manager.cookie_manager() {
        cookies.set_persistent_storage(&data.join("cookies.sqlite").to_string_lossy(), CookiePersistentStorage::Sqlite);
    }
    let context = WebContext::with_website_data_manager(&manager);
    // Before the first process of the context starts (`available`).
    context.set_sandbox_enabled(true);
    context.connect_download_started(|_, download| download.cancel());
    #[cfg(debug_assertions)]
    crate::dev::fake_site_linux(&context, &manager);
    let web = WebView::with_context(&context);
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_developer_extras(false);
        settings.set_enable_fullscreen(false);
        settings.set_enable_media_stream(false);
        settings.set_enable_webrtc(false);
    }
    Ok(web)
}

struct Bar {
    row: gtk::Box,
    back: gtk::Button,
    close: gtk::Button,
    progress: gtk::ProgressBar,
}

impl Bar {
    /// The app's bar: which site this is and who opened it, always in sight, out of the page.
    fn new(o: &Opening) -> Self {
        style(&o.accent);
        let domain = gtk::Label::new(Some(&o.rules.domain));
        // Cut at the start: the end of the name says whose the site is.
        domain.set_ellipsize(pango::EllipsizeMode::Start);
        domain.set_xalign(0.0);
        domain.style_context().add_class("site-domain");
        let opener = gtk::Label::new(Some(&format!("aperto da {}", o.skill_name)));
        opener.set_ellipsize(pango::EllipsizeMode::End);
        opener.set_xalign(0.0);
        opener.style_context().add_class("site-opener");
        let names = gtk::Box::new(gtk::Orientation::Vertical, 0);
        names.set_valign(gtk::Align::Center);
        names.add(&domain);
        names.add(&opener);
        let back = button("go-previous-symbolic", "Pagina precedente");
        back.set_sensitive(false);
        let close = button("window-close-symbolic", "Chiudi il sito");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        row.style_context().add_class("site-bar");
        row.pack_start(&back, false, false, 0);
        row.pack_start(&names, true, true, 4);
        row.pack_start(&close, false, false, 0);
        let progress = gtk::ProgressBar::new();
        progress.style_context().add_class("site-progress");
        Bar { row, back, close, progress }
    }
}

fn button(icon: &str, name: &str) -> gtk::Button {
    let b = gtk::Button::from_icon_name(Some(icon), gtk::IconSize::Button);
    b.set_size_request(48, 48);
    b.set_valign(gtk::Align::Center);
    b.set_tooltip_text(Some(name));
    if let Some(a) = b.accessible() {
        a.set_name(name);
    }
    b.style_context().add_class("site-button");
    b
}

fn problem() -> (gtk::Box, gtk::Button) {
    let text = gtk::Label::new(Some("Il sito non si apre. Controlla la connessione, poi riprova."));
    text.set_line_wrap(true);
    text.set_max_width_chars(32);
    text.set_justify(gtk::Justification::Center);
    let retry = gtk::Button::with_label("Riprova");
    retry.set_halign(gtk::Align::Center);
    retry.style_context().add_class("site-retry");
    let column = gtk::Box::new(gtk::Orientation::Vertical, 16);
    column.set_valign(gtk::Align::Center);
    column.set_halign(gtk::Align::Center);
    column.add(&text);
    column.add(&retry);
    let page = gtk::Box::new(gtk::Orientation::Vertical, 0);
    page.style_context().add_class("site-problem");
    page.pack_start(&column, true, true, 24);
    (page, retry)
}

/// The colours of the app, whatever the system's theme. Only widgets of the view have these
/// classes. `accent` is `#rrggbb` (`site::is_color`).
fn style(accent: &str) {
    let css = format!(
        ".site-bar {{ background: #ffffff; color: #14232b; padding: 4px; min-height: 48px; }}
        .site-domain {{ color: #14232b; font-weight: bold; font-size: 15px; }}
        .site-opener {{ color: #4d5f69; font-size: 13px; }}
        .site-button {{ background: transparent; border: none; box-shadow: none; color: #14232b; border-radius: 12px; outline: none; }}
        .site-button:hover {{ background: #eef2f4; }}
        .site-button:disabled {{ color: #a9b5bb; }}
        .site-button:focus, .site-retry:focus {{ box-shadow: inset 0 0 0 3px {accent}; }}
        .site-progress, .site-progress trough, .site-progress progress {{ min-height: 3px; min-width: 0; border: none; border-radius: 0; margin: 0; padding: 0; box-shadow: none; }}
        .site-progress trough {{ background: #e2e8eb; }}
        .site-progress progress {{ background: {accent}; }}
        .site-problem {{ background: #ffffff; }}
        .site-problem label {{ color: #14232b; font-size: 15px; }}
        .site-retry {{ background: #ffffff; border: 1px solid #14232b; border-radius: 12px; box-shadow: none; padding: 8px 20px; min-height: 30px; }}"
    );
    thread_local! {
        static STYLE: gtk::CssProvider = gtk::CssProvider::new();
    }
    STYLE.with(|provider| {
        if let Err(e) = provider.load_from_data(css.as_bytes()) {
            eprintln!("[site] style: {e}");
        }
        if let Some(screen) = gdk::Screen::default() {
            gtk::StyleContext::add_provider_for_screen(&screen, provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
    });
}
