//! Which Pi the app shows, how it gets an owner link, and what it remembers between starts.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use url::Url;

const NAME: &str = "pi-roam-desktop";

/// `~/.config/pi-roam-desktop/config.json`. Without the file: the default Pi on this machine.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub struct Config {
    /// The Pi's address.
    pub url: Url,
    /// The command that prints an owner link (`pi-roam login --link`), run when the page has no sign-in.
    pub owner_link_command: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            url: Url::parse("http://127.0.0.1:8799/").expect("a constant address"),
            owner_link_command: ["pi-roam", "login", "--link"].map(str::to_owned).into(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self, String> {
        let path = directory("XDG_CONFIG_HOME", ".config").join("config.json");
        let config: Self = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        if !matches!(config.url.scheme(), "http" | "https") {
            return Err(format!("{}: url is not http(s)", path.display()));
        }
        Ok(config)
    }

    /// The Pi's address of `route`, or its root's when `route` is none of the page's own to open.
    pub fn address(&self, route: &str) -> String {
        let own =
            crate::bridge::is_route_key(route) && !["/_pi-roam", "/_p4"].iter().any(|prefix| route.starts_with(prefix));
        self.url.join(if own { route } else { "/" }).unwrap_or_else(|_| self.url.clone()).into()
    }

    pub fn is_own(&self, address: &str) -> bool {
        Url::parse(address).is_ok_and(|address| address.origin() == self.url.origin())
    }

    /// Asks for a fresh owner link: its path and its token. It blocks, so call it off the main thread.
    pub fn owner_link(&self) -> Result<(String, String), String> {
        let (program, arguments) = self.owner_link_command.split_first().ok_or("ownerLinkCommand is empty")?;
        let output = Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("{program}: {error}"))?;
        let printed = String::from_utf8_lossy(&output.stdout);
        // What the command printed may hold a link, so an error never repeats its output.
        owner_link_in(&printed).ok_or_else(|| {
            let why = String::from_utf8_lossy(&output.stderr);
            let why = why.lines().rfind(|line| !line.trim().is_empty() && !line.contains("sign-in/")).unwrap_or("");
            format!("{program} gave no owner link ({}). {why}", output.status)
        })
    }
}

/// The path and token of the first owner link in `text`. Its host is the Pi's own name for itself, so it is not used.
fn owner_link_in(text: &str) -> Option<(String, String)> {
    text.split_whitespace().filter_map(|word| Url::parse(word).ok()).find_map(|link| {
        let token = link.fragment().filter(|token| !token.is_empty())?;
        let path = link.path();
        let owner = ["/_pi-roam/sign-in/owner/", "/_p4/sign-in/owner/"].contains(&path);
        owner.then(|| (path.to_owned(), token.to_owned()))
    })
}

/// What the app remembers: where its last window was, and its zoom.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Remembered {
    pub route: String,
    pub zoom: f64,
}

impl Default for Remembered {
    fn default() -> Self {
        Self { route: "/".into(), zoom: 1.0 }
    }
}

impl Remembered {
    fn path() -> PathBuf {
        directory("XDG_STATE_HOME", ".local/state").join("window.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::path();
        let saved = fs::create_dir_all(path.parent().expect("a file in a folder"))
            .and_then(|()| fs::write(&path, serde_json::to_string(self).unwrap_or_default()));
        if let Err(error) = saved {
            eprintln!("{}: {error}", path.display());
        }
    }
}

/// The app's folder of one kind, by the XDG variable or its default under the home.
pub fn directory(variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(default))
        .join(NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_owner_link() {
        let printed = "Open http://127.0.0.1:8799/_pi-roam/sign-in/owner/#abc_1-2\nIt works once, for 10 minutes.";
        let link = Some(("/_pi-roam/sign-in/owner/".to_owned(), "abc_1-2".to_owned()));
        assert_eq!(owner_link_in(printed), link);
        assert_eq!(owner_link_in("Open http://127.0.0.1:8799/_pi-roam/sign-in/owner/"), None);
        assert_eq!(owner_link_in("http://127.0.0.1/elsewhere#abc"), None);
    }

    #[test]
    fn opens_only_the_pages_own_routes() {
        let config = Config { url: Url::parse("https://pi.example:8446/").unwrap(), ..Config::default() };
        assert_eq!(config.address("/w/a?app=b"), "https://pi.example:8446/w/a?app=b");
        assert_eq!(config.address("/_pi-roam/signed-in"), "https://pi.example:8446/");
        assert_eq!(config.address("//evil.example/"), "https://pi.example:8446/");
        assert!(config.is_own("https://pi.example:8446/w"));
        assert!(!config.is_own("https://pi.example/w"));
        assert!(!config.is_own("https://pi.example:8446.evil.example/"));
    }
}
