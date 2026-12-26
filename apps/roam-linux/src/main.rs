//! Pi Roam for Linux: a native window (GTK 3 and WebKitGTK) that shows a Pi's page, on this machine or another.

mod bridge;
mod config;
mod window;

use std::cell::RefCell;
use std::process::ExitCode;
use std::rc::Rc;

use gtk::prelude::*;
use webkit2gtk::{DownloadExt, WebContext, WebContextExt, WebsiteDataManager};

use config::{directory, Config, Remembered};

pub const APP_ID: &str = "co.teamlewis.PiRoam";

/// What every window of the app shares.
pub struct Shared {
    pub app: gtk::Application,
    pub config: Config,
    pub context: WebContext,
    pub remembered: RefCell<Remembered>,
}

fn main() -> ExitCode {
    let config = match Config::load() {
        Ok(config) => config,
        Err(why) => {
            eprintln!("pi-roam-desktop: {why}");
            return ExitCode::FAILURE;
        }
    };
    gtk::glib::set_prgname(Some(APP_ID));
    gtk::glib::set_application_name("Pi Roam");
    let app = gtk::Application::new(Some(APP_ID), Default::default());
    let shared: Rc<RefCell<Option<Rc<Shared>>>> = Rc::default();
    // A second start of the app opens another window of the first.
    app.connect_activate(move |app| {
        let shared = shared
            .borrow_mut()
            .get_or_insert_with(|| {
                follow_color_scheme();
                Rc::new(Shared {
                    app: app.clone(),
                    config: config.clone(),
                    context: web_context(app),
                    remembered: RefCell::new(Remembered::load()),
                })
            })
            .clone();
        let address = shared.config.address(&shared.remembered.borrow().route);
        window::open(&shared, &address);
    });
    let status = app.run();
    ExitCode::from(status.value().clamp(0, 255) as u8)
}

/// The web views' context: the page's storage (its sign-in) lasts between starts, and downloads go to Downloads.
fn web_context(app: &gtk::Application) -> WebContext {
    let data = directory("XDG_DATA_HOME", ".local/share");
    // The page's storage holds the owner's sign-in: this user's alone.
    use std::os::unix::fs::DirBuilderExt;
    if let Err(error) = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&data) {
        eprintln!("{}: {error}", data.display());
    }
    let manager = WebsiteDataManager::builder()
        .base_data_directory(data.to_string_lossy().as_ref())
        .base_cache_directory(directory("XDG_CACHE_HOME", ".cache").to_string_lossy().as_ref())
        .build();
    let context = WebContext::with_website_data_manager(&manager);
    let app = app.clone();
    context.connect_download_started(move |_, download| {
        download.connect_decide_destination(|download, suggested| {
            let folder =
                gtk::glib::user_special_dir(gtk::glib::UserDirectory::Downloads).unwrap_or_else(gtk::glib::home_dir);
            let path = free_path(&folder, suggested);
            if let Ok(address) = gtk::glib::filename_to_uri(&path, None) {
                download.set_destination(&address);
            }
            true
        });
        let failed = Rc::new(std::cell::Cell::new(false));
        download.connect_failed({
            let failed = failed.clone();
            move |_, _| failed.set(true)
        });
        let app = app.clone();
        download.connect_finished(move |download| {
            let name = download
                .destination()
                .and_then(|address| gtk::glib::filename_from_uri(&address).ok())
                .and_then(|(path, _)| path.file_name().map(|name| name.to_string_lossy().into_owned()));
            let title = if failed.get() { "Download failed" } else { "Downloaded" };
            let note = gtk::gio::Notification::new(title);
            note.set_body(name.as_deref());
            app.send_notification(None, &note);
        });
    });
    context
}

/// A path in `folder` for a download named `suggested`, which no file has.
fn free_path(folder: &std::path::Path, suggested: &str) -> std::path::PathBuf {
    let name = suggested.rsplit('/').next().filter(|name| !["", ".", ".."].contains(name)).unwrap_or("download");
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (0..)
        .map(|n| if n == 0 { name.to_owned() } else { format!("{stem} ({n}){extension}") })
        .map(|name| folder.join(name))
        .find(|path| !path.exists())
        .expect("a free name")
}

/// GTK 3 does not follow the desktop's light or dark setting by itself, and WebKit asks GTK.
fn follow_color_scheme() {
    const SCHEMA: &str = "org.gnome.desktop.interface";
    let known = gtk::gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key("color-scheme"));
    let (true, Some(gtk_settings)) = (known, gtk::Settings::default()) else {
        return;
    };
    let desktop = gtk::gio::Settings::new(SCHEMA);
    let apply = move |desktop: &gtk::gio::Settings| {
        gtk_settings.set_gtk_application_prefer_dark_theme(desktop.string("color-scheme") == "prefer-dark");
    };
    apply(&desktop);
    desktop.connect_changed(Some("color-scheme"), move |desktop, _| apply(desktop));
    // It lasts as long as the app.
    std::mem::forget(desktop);
}

#[cfg(test)]
mod tests {
    use super::free_path;

    #[test]
    fn a_download_never_overwrites_or_leaves_its_folder() {
        let folder = std::env::temp_dir().join(format!("pi-roam-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(free_path(&folder, "../../a.txt"), folder.join("a.txt"));
        assert_eq!(free_path(&folder, ".."), folder.join("download"));
        std::fs::write(folder.join("a.txt"), "").unwrap();
        assert_eq!(free_path(&folder, "a.txt"), folder.join("a (1).txt"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
