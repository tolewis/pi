//! The host bridge (`apps/roam/plugins/host-bridge/spec/README.md`), without GTK or WebKit: how the app reads the
//! page's messages, and the handshake's rules. `tests` runs the spec's conformance cases against it.

use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};

pub const VERSION: u64 = 1;
const NUMBER_MAX: f64 = 9_007_199_254_740_991.0;
const LENGTH_MAX: f64 = 100_000.0;
const KEY_MAX: usize = 2_048;

/// What the page says, as far as this app uses it.
#[derive(Debug, Clone, PartialEq)]
pub enum PageMessage {
    Hello(Appearance),
    Ready(u64),
    Appearance(Appearance),
    Bye,
    Route {
        key: String,
        title: String,
    },
    SignedOut(u64),
    /// A message of a capability this app does not name (`pointer`, `drag`, `download`).
    Unused,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    System,
    Light,
    Dark,
}

/// How the app takes whatever the page sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Reading {
    Take(PageMessage),
    Ignore,
    Report(String),
    Foreign,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    appearance: Appearance,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Preference {
    preference: Appearance,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Numbered {
    #[serde(deserialize_with = "number")]
    sequence: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Route {
    key: String,
    title: String,
    #[serde(rename = "entry")]
    _entry: Entry,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Entry {
    Push,
    Replace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pointer {
    #[serde(rename = "sequence", deserialize_with = "number")]
    _sequence: u64,
    #[serde(rename = "ask", deserialize_with = "number")]
    _ask: u64,
    #[serde(deserialize_with = "required")]
    control: Option<Rect>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Drag {
    files: Vec<DragFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DragFile {
    file: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Download {
    #[serde(rename = "ask", deserialize_with = "number")]
    _ask: u64,
    #[serde(deserialize_with = "required")]
    url: Option<String>,
}

/// A number the host gave: an integer from 1 to 2^53 - 1.
fn number<'de, D: Deserializer<'de>>(from: D) -> Result<u64, D::Error> {
    let value = f64::deserialize(from)?;
    if value.fract() != 0.0 || !(1.0..=NUMBER_MAX).contains(&value) {
        return Err(D::Error::custom("not a number the host gives"));
    }
    Ok(value as u64)
}

/// A field that may be `null` but must be there (serde takes a missing `Option` as `None`).
fn required<'de, D: Deserializer<'de>, T: Deserialize<'de>>(from: D) -> Result<Option<T>, D::Error> {
    Option::deserialize(from)
}

fn length(text: &str, min: usize, max: usize, what: &str) -> Result<(), String> {
    let count = text.chars().take(max + 1).count();
    if count < min || count > max {
        return Err(format!("{what}: not {min} to {max} code points"));
    }
    Ok(())
}

fn body<T: DeserializeOwned>(fields: Map<String, Value>) -> Result<T, String> {
    serde_json::from_value(Value::Object(fields)).map_err(|error| error.to_string())
}

/// Parses JSON as JavaScript writes it: a text there may hold a lone surrogate, which no Rust text can. Each becomes
/// U+FFFD, one code point as the spec counts it.
pub fn parse(json: &str) -> Option<Value> {
    fn unit(text: &str) -> Option<u32> {
        let digits = text.strip_prefix("\\u")?.get(..4)?;
        u32::from_str_radix(digits, 16).ok()
    }
    let mut whole = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.find('\\') {
        whole.push_str(&rest[..at]);
        rest = &rest[at..];
        let taken = match unit(rest) {
            Some(0xd800..=0xdbff) if matches!(unit(&rest[6..]), Some(0xdc00..=0xdfff)) => 12,
            Some(0xd800..=0xdfff) => {
                whole.push('\u{fffd}');
                rest = &rest[6..];
                continue;
            }
            // An escape of one ASCII character, or a `\u` whose digits are plain text to this loop.
            _ => rest.len().min(2),
        };
        whole.push_str(rest.get(..taken)?);
        rest = &rest[taken..];
    }
    whole.push_str(rest);
    serde_json::from_str(&whole).ok()
}

/// Reads whatever the page sent (a trust boundary).
pub fn read_page_message(value: Value) -> Reading {
    let Value::Object(mut fields) = value else {
        return Reading::Ignore;
    };
    let version = fields.remove("version").and_then(|version| version.as_f64());
    let Some(Value::String(kind)) = fields.remove("kind") else {
        return Reading::Ignore;
    };
    if version != Some(VERSION as f64) {
        let whole = version.is_some_and(|version| version.fract() == 0.0 && version.abs() <= NUMBER_MAX);
        return if kind == "hello" && whole { Reading::Foreign } else { Reading::Ignore };
    }
    let message = match kind.as_str() {
        "hello" => body::<Hello>(fields).map(|hello| PageMessage::Hello(hello.appearance)),
        "ready" => body::<Numbered>(fields).map(|ready| PageMessage::Ready(ready.sequence)),
        "appearance" => body::<Preference>(fields).map(|told| PageMessage::Appearance(told.preference)),
        "bye" => body::<Empty>(fields).map(|_| PageMessage::Bye),
        "signedOut" => body::<Numbered>(fields).map(|told| PageMessage::SignedOut(told.sequence)),
        "route" => body::<Route>(fields).and_then(|route| {
            length(&route.key, 1, KEY_MAX, "key")?;
            length(&route.title, 0, 256, "title")?;
            Ok(PageMessage::Route { key: route.key, title: route.title })
        }),
        "pointer" => body::<Pointer>(fields).and_then(|pointer| {
            let fits = pointer.control.is_none_or(|rect| {
                [rect.x, rect.y, rect.width, rect.height].iter().all(|side| (0.0..=LENGTH_MAX).contains(side))
            });
            fits.then_some(PageMessage::Unused).ok_or_else(|| "control: out of range".to_owned())
        }),
        "drag" => body::<Drag>(fields).and_then(|drag| {
            if drag.files.is_empty() || drag.files.len() > 100 {
                return Err("files: not 1 to 100".to_owned());
            }
            for file in &drag.files {
                length(&file.file, 1, 64, "file")?;
                length(&file.name, 1, 255, "name")?;
                if file.name == "." || file.name == ".." || file.name.contains(['/', '\0']) {
                    return Err("name: no file's name".to_owned());
                }
            }
            Ok(PageMessage::Unused)
        }),
        "download" => body::<Download>(fields).and_then(|download| {
            if let Some(url) = &download.url {
                length(url, 1, 8_192, "url")?;
            }
            Ok(PageMessage::Unused)
        }),
        _ => return Reading::Ignore,
    };
    match message {
        Ok(message) => Reading::Take(message),
        Err(why) => Reading::Report(format!("{kind}: {why}")),
    }
}

/// Whether `key` is a route of the page's own: a plain absolute path with an optional query, never off its origin.
pub fn is_route_key(key: &str) -> bool {
    if length(key, 1, KEY_MAX, "key").is_err() || !key.starts_with('/') || key.starts_with("//") {
        return false;
    }
    if key.chars().any(|c| c == '\\' || c == '#' || c <= '\u{1f}' || c == '\u{7f}') {
        return false;
    }
    let path = key.split('?').next().unwrap_or_default();
    path.split('/').all(|segment| match percent_decoded(segment) {
        Some(decoded) => decoded != "." && decoded != ".." && !decoded.contains('\\'),
        None => false,
    })
}

/// `decodeURIComponent`: `None` where it throws.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let digits = bytes.get(at + 1..at + 3)?;
            if !digits.iter().all(u8::is_ascii_hexdigit) {
                return None;
            }
            decoded.push(u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?);
            at += 3;
        } else {
            decoded.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

/// The host's side of the handshake: whether the page is covered, and the numbers it gives.
#[derive(Default)]
pub struct Handshake {
    uncovered: bool,
    signed_out: bool,
    asked: Option<u64>,
    latest: Option<u64>,
    sequence: u64,
}

impl Handshake {
    pub fn covered(&self) -> bool {
        !self.uncovered
    }

    pub fn signed_out(&self) -> bool {
        self.signed_out
    }

    /// The app signed in: the page may speak again.
    pub fn signed_in(&mut self) {
        self.signed_out = false;
        self.left();
    }

    /// A new document was committed: the number of the `hello` to send, if any.
    pub fn commit(&mut self) -> Option<u64> {
        (!self.signed_out).then(|| self.hello())
    }

    /// Takes a page's message: the number of the `hello` to send, if any.
    pub fn page(&mut self, reading: &Reading) -> Option<u64> {
        if self.signed_out {
            return None;
        }
        match reading {
            Reading::Foreign | Reading::Take(PageMessage::Bye) => self.left(),
            Reading::Take(PageMessage::Hello(_)) => return Some(self.hello()),
            Reading::Take(PageMessage::Ready(sequence)) => {
                if self.asked.is_some_and(|asked| *sequence >= asked) {
                    self.uncovered = true;
                    self.asked = None;
                }
            }
            Reading::Take(PageMessage::SignedOut(sequence))
                if self.latest.is_some_and(|latest| *sequence >= latest) =>
            {
                self.signed_out = true;
                self.uncovered = false;
            }
            _ => {}
        }
        None
    }

    fn hello(&mut self) -> u64 {
        self.uncovered = false;
        self.sequence += 1;
        self.asked = Some(self.sequence);
        self.latest = self.asked;
        self.sequence
    }

    fn left(&mut self) {
        self.uncovered = false;
        self.asked = None;
        self.latest = None;
    }
}

/// The app's `hello`: the window manager draws the window's frame, so nothing of the page is covered.
pub fn hello(sequence: u64) -> Value {
    json!({
        "kind": "hello",
        "version": VERSION,
        "sequence": sequence,
        "values": {
            "insets": { "top": 0, "right": 0, "bottom": 0, "left": 0 },
            "titlebarArea": { "x": 0, "y": 0, "width": 0, "height": 0 },
            // The page's own top bar gets the window's whole width, also while it resizes.
            "titlebarAreaInsetRight": 0,
            "regions": [],
        },
        "capabilities": ["signIn", "route"],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cases() -> Value {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../roam/plugins/host-bridge/spec/fixture/conformance.json");
        parse(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn takes_the_pages_messages_as_the_spec_says() {
        let cases = cases();
        let messages = cases["pageMessages"].as_array().unwrap();
        assert!(!messages.is_empty());
        for case in messages {
            let took = match read_page_message(case["message"].clone()) {
                Reading::Take(_) => "take",
                Reading::Ignore => "ignore",
                Reading::Report(_) => "report",
                Reading::Foreign => "foreign",
            };
            assert_eq!(took, case["expect"], "{}", case["name"]);
        }
    }

    #[test]
    fn knows_the_pages_route_keys() {
        for case in cases()["routeKeys"].as_array().unwrap() {
            assert_eq!(is_route_key(case["key"].as_str().unwrap()), case["own"], "{}", case["key"]);
        }
    }

    #[test]
    fn follows_the_handshakes_traces() {
        let mut ran = 0;
        for trace in cases()["traces"].as_array().unwrap() {
            let steps = trace["steps"].as_array().unwrap();
            let mut host = Handshake::default();
            for (at, step) in steps.iter().enumerate() {
                let name = format!("{} (step {at})", trace["name"]);
                let sent = match step["event"]["kind"].as_str().unwrap() {
                    "commit" => host.commit().map(|n| ("hello", n)),
                    "page" => host.page(&read_page_message(step["event"]["message"].clone())).map(|n| ("hello", n)),
                    // This app's values never change: only the number moves on.
                    "values-changed" if !host.signed_out => {
                        host.sequence += 1;
                        Some(("values", host.sequence))
                    }
                    "values-changed" => None,
                    other => panic!("{name}: an event {other}"),
                };
                let sends: Vec<Value> = sent.iter().map(|(kind, n)| json!({ "kind": kind, "sequence": n })).collect();
                assert_eq!(Value::Array(sends), step["sends"], "{name}");
                assert_eq!(host.covered(), step["covered"], "{name}");
                assert_eq!(host.signed_out(), step["signedOut"], "{name}");
            }
            ran += 1;
        }
        assert!(ran > 0);
    }

    #[test]
    fn parses_lone_surrogates() {
        assert_eq!(parse(r#""a\ud800b""#), Some(json!("a\u{fffd}b")));
        assert_eq!(parse(r#""\ud83d\ude00""#), Some(json!("\u{1f600}")));
        assert_eq!(parse(r#""\\ud800""#), Some(json!("\\ud800")));
        assert_eq!(parse(r#""é\"""#), Some(json!("é\"")));
        assert_eq!(parse("undefined"), None);
    }

    #[test]
    fn says_a_hello_of_the_specs_shape() {
        let hello = hello(3);
        assert_eq!(hello["sequence"], 3);
        assert_eq!(hello["capabilities"], json!(["signIn", "route"]));
    }
}
