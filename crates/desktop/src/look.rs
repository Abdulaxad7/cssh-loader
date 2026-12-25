//! Colours and background, remembered in this browser.

use crate::input;

#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    /// `None` follows the system.
    pub dark: Option<bool>,
    pub accent: usize,
    pub paper: usize,
}

/// Name, colour, and a darker shade that carries white text.
pub const ACCENTS: [(&str, &str, &str); 7] = [
    ("Orange", "#e95420", "#c03f0f"),
    ("Olive", "#5f9a14", "#3f6f01"),
    ("Green", "#0a9a68", "#026e4a"),
    ("Blue", "#2f8cf0", "#005bb5"),
    ("Purple", "#8d7ce6", "#5f4cc0"),
    ("Magenta", "#c561c5", "#963a96"),
    ("Red", "#e4546a", "#b3122a"),
];

pub const PAPERS: [(&str, &str); 6] = [
    (
        "Ubuntu",
        "radial-gradient(90% 120% at 85% 10%,#e9542099,transparent 60%),\
         radial-gradient(80% 100% at 15% 95%,#772953,transparent 65%),linear-gradient(140deg,#4a1539,#2c001e)",
    ),
    (
        "Midnight",
        "radial-gradient(90% 110% at 80% 0%,#2b5ea8,transparent 60%),linear-gradient(150deg,#14264d,#070d1f)",
    ),
    (
        "Forest",
        "radial-gradient(90% 110% at 20% 0%,#3f8f6b,transparent 60%),linear-gradient(160deg,#17453a,#081c17)",
    ),
    (
        "Dusk",
        "linear-gradient(180deg,#2a2350,#8a3f6b 60%,#d9775a)",
    ),
    ("Slate", "linear-gradient(150deg,#4b535c,#23282d)"),
    ("Black", "#101010"),
];

fn storage() -> Option<web_sys::Storage> {
    input::window().local_storage().ok()?
}

fn read(name: &str) -> Option<String> {
    storage()?.get_item(name).ok()?
}

impl Look {
    pub fn load() -> Self {
        let index = |name, len| {
            read(name)
                .and_then(|v| v.parse().ok())
                .filter(|i| *i < len)
                .unwrap_or(0)
        };
        Self {
            dark: read("dark").and_then(|v| v.parse().ok()),
            accent: index("accent", ACCENTS.len()),
            paper: index("paper", PAPERS.len()),
        }
    }

    pub fn save(self) {
        let Some(storage) = storage() else { return };
        let _ = match self.dark {
            Some(dark) => storage.set_item("dark", &dark.to_string()),
            None => storage.remove_item("dark"),
        };
        let _ = storage.set_item("accent", &self.accent.to_string());
        let _ = storage.set_item("paper", &self.paper.to_string());
    }

    pub fn is_dark(self) -> bool {
        let system = || {
            input::window()
                .match_media("(prefers-color-scheme: dark)")
                .ok()
                .flatten()
        };
        self.dark
            .unwrap_or_else(|| system().is_some_and(|m| m.matches()))
    }

    pub fn apply(self) {
        let scheme = match self.dark {
            Some(true) => "dark",
            Some(false) => "light",
            None => "light dark",
        };
        let (_, accent, strong) = ACCENTS[self.accent];
        let paper = PAPERS[self.paper].1;
        let style =
            format!("color-scheme:{scheme};--accent:{accent};--strong:{strong};--paper:{paper}");
        if let Some(root) = input::window()
            .document()
            .and_then(|d| d.document_element())
        {
            let _ = root.set_attribute("style", &style);
        }
    }
}
