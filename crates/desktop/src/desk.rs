//! The desktop shell: top bar, dock and window manager.

use std::{collections::HashMap, sync::Arc};

use cssh_protocol::{Call, Program, Reply, SHARED_SCREEN, ScreenEvent, Shown, WebStart};
use leptos::{prelude::*, task::spawn_local};
use wasm_bindgen::{JsCast, prelude::*};
use web_sys::PointerEvent;

use crate::{
    bar::{Calendar, Switcher},
    dialog::{Ask, DialogHost, Dialogs},
    editor::Editor,
    files::Files,
    input,
    login::Login,
    look::Look,
    menu::{Item, Menu, MenuHost, item},
    monitor::Monitor,
    overview::{self, Picks, Shade, Slot},
    program::ProgramApp,
    rpc,
    services::{Logs, Services},
    settings::Settings,
    software::Software,
    term::{TerminalApp, quote},
    trash::Trash,
    usage::{Properties, Usage},
    viewer::Viewer,
    web::Web,
};

#[derive(Clone, PartialEq)]
pub enum App {
    Files(String),
    Editor(String),
    Terminal(Option<String>),
    Monitor,
    Services,
    Logs(String),
    /// The address it shows; empty for the start page.
    Web(String),
    /// A web page that another one opened.
    Popup(String),
    /// A graphical Linux program: its name and command. Without a command,
    /// the screen for those started in terminals.
    Program(String, String),
    Settings,
    Trash,
    Software,
    /// Pictures, PDFs, sound and video.
    Viewer(String),
    /// Disk usage of a folder.
    Usage(String),
    Properties(String),
    /// A terminal that starts with this command: title and command.
    Run(String, String),
}

impl App {
    fn title(&self) -> String {
        match self {
            App::Files(_) => "Files".into(),
            App::Editor(path) => path.rsplit('/').next().unwrap_or(path).to_owned(),
            App::Terminal(_) => "Terminal".into(),
            App::Monitor => "System Monitor".into(),
            App::Services => "Services".into(),
            App::Logs(name) => format!("Logs: {name}"),
            App::Web(_) | App::Popup(_) => "Web Browser".into(),
            App::Settings => "Settings".into(),
            App::Trash => "Trash".into(),
            App::Software => "Software".into(),
            App::Usage(_) => "Disk Usage".into(),
            App::Viewer(path) => path.rsplit('/').next().unwrap_or(path).to_owned(),
            App::Properties(path) => {
                format!("{} Properties", path.rsplit('/').next().unwrap_or(path))
            }
            App::Run(title, _) | App::Program(title, _) => title.clone(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            App::Files(_) => Kind::Files,
            App::Editor(_) => Kind::Editor,
            App::Terminal(_) | App::Run(..) => Kind::Terminal,
            App::Monitor => Kind::Monitor,
            App::Services => Kind::Services,
            App::Logs(_) => Kind::Logs,
            App::Web(_) | App::Popup(_) => Kind::Web,
            App::Program(..) => Kind::Program,
            App::Settings => Kind::Settings,
            App::Trash => Kind::Trash,
            App::Software => Kind::Software,
            App::Viewer(_) => Kind::Viewer,
            App::Usage(_) => Kind::Usage,
            App::Properties(_) => Kind::Properties,
        }
    }

    /// These gain nothing from being open twice.
    fn single(&self) -> bool {
        match self {
            App::Program(_, command) => command.is_empty(),
            _ => !self.kind().tabbed(),
        }
    }
}

/// One icon in the dock.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Files,
    Terminal,
    Monitor,
    Services,
    Editor,
    Logs,
    Web,
    Settings,
    Trash,
    Software,
    Viewer,
    Usage,
    Properties,
    Program,
}

impl Kind {
    pub const ALL: [Kind; 14] = [
        Kind::Files,
        Kind::Terminal,
        Kind::Web,
        Kind::Software,
        Kind::Monitor,
        Kind::Services,
        Kind::Settings,
        Kind::Usage,
        Kind::Editor,
        Kind::Logs,
        Kind::Viewer,
        Kind::Properties,
        Kind::Program,
        Kind::Trash,
    ];

    /// These can have several windows, and several tabs in each.
    fn tabbed(self) -> bool {
        matches!(self, Kind::Files | Kind::Terminal | Kind::Web)
    }

    /// Label, style class and icon outline.
    pub fn look(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Kind::Files => ("Files", "files", "M4 7h5l2 2h9v9H4z"),
            Kind::Terminal => ("Terminal", "terminal", "M6 8l4 4-4 4M12 16h6"),
            Kind::Monitor => ("System Monitor", "monitor", "M3 12h4l3-6 4 12 3-6h4"),
            Kind::Services => (
                "Services",
                "services",
                "M5 6h14v5H5zM5 13h14v5H5zM8 8.5h.01M8 15.5h.01",
            ),
            Kind::Editor => (
                "Text Editor",
                "text",
                "M7 4h10v16H7zM10 9h4M10 12h4M10 15h2",
            ),
            Kind::Logs => ("Logs", "logs", "M5 7h14M5 11h14M5 15h9"),
            Kind::Web => (
                "Web Browser",
                "web",
                "M12 4a8 8 0 1 0 0 16 8 8 0 1 0 0-16M4 12h16M12 4c-5 5-5 11 0 16M12 4c5 5 5 11 0 16",
            ),
            Kind::Settings => (
                "Settings",
                "settings-icon",
                "M4 7h9M17 7h3M4 12h3M11 12h9M4 17h8M16 17h4M15 5v4M9 10v4M14 15v4",
            ),
            Kind::Trash => (
                "Trash",
                "trash",
                "M5 7h14M10 7V4h4v3M7 7l1 13h8l1-13M10.5 11v5M13.5 11v5",
            ),
            Kind::Software => (
                "Software",
                "software",
                "M6 8h12l1 12H5zM9 8a3 3 0 0 1 6 0M12 11v5M9.5 14l2.5 2.5 2.5-2.5",
            ),
            Kind::Viewer => (
                "Viewer",
                "viewer",
                "M4 5h16v14H4zM4 16l5-5 4 4 3-3 4 4M15 9h.01",
            ),
            Kind::Usage => (
                "Disk Usage",
                "usage",
                "M12 4a8 8 0 1 0 8 8h-8zM15 3.5A8 8 0 0 1 20.5 9H15z",
            ),
            Kind::Program => ("Linux Programs", "program", "M4 5h16v12H4zM9 20h6M12 17v3"),
            Kind::Properties => (
                "Properties",
                "properties",
                "M12 4a8 8 0 1 0 0 16 8 8 0 1 0 0-16M12 11v5M12 8h.01",
            ),
        }
    }

    /// These stay in the dock. The others show only while they have windows.
    fn pinned(self) -> bool {
        self.launchable() && !matches!(self, Kind::Editor | Kind::Usage)
    }

    /// Listed among all apps. The others open from a file or a service.
    pub fn launchable(self) -> bool {
        self == Kind::Editor || self.fresh(String::new()).is_some()
    }

    /// What to start when nothing in particular is asked for.
    fn fresh(self, home: String) -> Option<App> {
        match self {
            Kind::Files => Some(App::Files(home)),
            Kind::Terminal => Some(App::Terminal(None)),
            Kind::Monitor => Some(App::Monitor),
            Kind::Services => Some(App::Services),
            Kind::Web => Some(App::Web(String::new())),
            Kind::Settings => Some(App::Settings),
            Kind::Trash => Some(App::Trash),
            Kind::Software => Some(App::Software),
            Kind::Usage => Some(App::Usage("/".into())),
            Kind::Editor | Kind::Logs | Kind::Viewer | Kind::Properties | Kind::Program => None,
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct Info {
    pub session: String,
    pub home: String,
    pub os: String,
    pub hostname: String,
    pub user: String,
}

/// One tab. Windows that cannot have tabs hold exactly one.
#[derive(Clone, Copy)]
pub struct Tab {
    pub id: u32,
    pub dirty: RwSignal<bool>,
    pub title: RwSignal<String>,
    /// Files keeps its current folder here, for opening another tab.
    pub app: StoredValue<App>,
}

/// How a window sits on the desktop.
#[derive(Clone, Copy, PartialEq)]
pub enum Place {
    Free,
    Full,
    Left,
    Right,
}

impl Place {
    /// The part of the screen it fills, right of the dock and below the bar.
    fn style(self) -> &'static str {
        match self {
            Place::Free => "",
            Place::Full => "left:68px;top:30px;right:0;bottom:0",
            Place::Left => "left:68px;top:30px;width:calc((100% - 68px)/2);bottom:0",
            Place::Right => "right:0;top:30px;width:calc((100% - 68px)/2);bottom:0",
        }
    }

    /// Where a window dropped at this point should go.
    fn at(x: f64, y: f64) -> Option<Self> {
        if y <= 32.0 {
            Some(Place::Full)
        } else if x <= 68.0 {
            Some(Place::Left)
        } else {
            (x >= input::viewport().0 - 14.0).then_some(Place::Right)
        }
    }
}

#[derive(Clone, Copy)]
pub struct Win {
    pub id: u32,
    pub minimised: RwSignal<bool>,
    place: RwSignal<Place>,
    /// x, y, width, height while free, and to return to.
    area: RwSignal<(f64, f64, f64, f64)>,
    z: RwSignal<u32>,
    pub kind: Kind,
    tabs: RwSignal<Vec<Tab>>,
    /// The tab in front.
    current: RwSignal<u32>,
}

impl Win {
    fn dirty(self) -> bool {
        self.tabs.with(|t| t.iter().any(|t| t.dirty.get()))
    }

    /// Where it really is now: x, y, width, height.
    pub fn rect(self) -> (f64, f64, f64, f64) {
        let (vw, vh) = input::viewport();
        let half = (vw - 68.0) / 2.0;
        match self.place.get() {
            Place::Free => self.area.get(),
            Place::Full => (68.0, 30.0, vw - 68.0, vh - 30.0),
            Place::Left => (68.0, 30.0, half, vh - 30.0),
            Place::Right => (68.0 + half, 30.0, half, vh - 30.0),
        }
    }

    fn toggle_full(self) {
        self.place.update(|p| {
            *p = if *p == Place::Full {
                Place::Free
            } else {
                Place::Full
            }
        });
    }

    pub fn title(self) -> String {
        let current = self.current.get();
        self.tabs
            .with(|t| t.iter().find(|t| t.id == current).map(|t| t.title.get()))
            .unwrap_or_default()
    }
}

/// Files that were cut or copied, shared by all Files windows.
#[derive(Clone, PartialEq)]
pub struct Clip {
    pub paths: Vec<String>,
    pub cut: bool,
}

type Keeper = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone, Copy)]
pub struct Desk {
    pub clip: RwSignal<Option<Clip>>,
    /// Paths being dragged out of a Files window.
    pub dragging: RwSignal<Option<Vec<String>>>,
    /// What Undo would bring back from the Trash.
    pub undo: RwSignal<Vec<String>>,
    /// Goes up whenever files change, so every Files window refreshes.
    pub changes: RwSignal<u32>,
    pub info: RwSignal<Option<Info>>,
    pub lost: RwSignal<Option<String>>,
    pub focused: RwSignal<Option<u32>>,
    pub dialogs: Dialogs,
    pub menu: RwSignal<Option<Menu>>,
    /// Goes up when the front tab should take the keyboard back.
    wake: RwSignal<u32>,
    pub wins: RwSignal<Vec<Win>>,
    pub look: RwSignal<Look>,
    pub overview: RwSignal<bool>,
    /// What is typed into the overview, and where it shows each window.
    pub query: RwSignal<String>,
    pub slots: RwSignal<Vec<(u32, Slot)>>,
    /// Windows in the order of Alt+Tab, and the chosen one.
    pub switcher: RwSignal<Option<(Vec<u32>, usize)>>,
    /// Windows of programs that were started in terminals.
    pub programs: RwSignal<Vec<Shown>>,
    /// Programs installed on the server, for the overview.
    pub installed: RwSignal<Vec<Program>>,
    /// Asked before a window closes. False keeps it open.
    keepers: StoredValue<HashMap<u32, Keeper>>,
    /// Where the window being dragged would land.
    preview: RwSignal<Option<Place>>,
    count: StoredValue<u32>,
    owner: StoredValue<Owner>,
}

impl Desk {
    pub fn open(self, app: App) {
        if app.single()
            && let Some(win) = self.wins.get_untracked().into_iter().find(|w| {
                w.tabs
                    .with_untracked(|t| t.iter().any(|t| t.app.with_value(|a| *a == app)))
            })
        {
            return self.raise(win);
        }
        let kind = app.kind();
        let tab = self.tab(app);
        let id = self.next_id();
        let step = f64::from(id % 8) * 28.0;
        let (w, h) = input::viewport();
        let wanted: (f64, f64) = if kind == Kind::Properties {
            (430.0, 500.0)
        } else {
            (820.0, 520.0)
        };
        let size = (wanted.0.min(w - 100.0), wanted.1.min(h - 80.0));
        // Owned by the desktop, not by whichever window asked for it.
        let win = self.owner.get_value().with(|| Win {
            id,
            minimised: RwSignal::new(false),
            place: RwSignal::new(Place::Free),
            area: RwSignal::new((100.0 + step, 44.0 + step, size.0, size.1)),
            z: RwSignal::new(0),
            kind,
            tabs: RwSignal::new(vec![tab]),
            current: RwSignal::new(tab.id),
        });
        self.wins.update(|list| list.push(win));
        self.raise(win);
    }

    pub fn session(self) -> String {
        self.info
            .with_untracked(|i| i.as_ref().map(|i| i.session.clone()))
            .unwrap_or_default()
    }

    /// Runs commands with full rights in a terminal, where the user sees them
    /// and types the password. It never passes through this program's hands.
    pub fn admin(self, title: &str, commands: &[String]) {
        let root = self
            .info
            .with_untracked(|i| i.as_ref().is_some_and(|i| i.user == "root"));
        let sudo = if root { "" } else { "sudo " };
        let line: Vec<_> = commands.iter().map(|c| format!("{sudo}{c}")).collect();
        self.open(App::Run(title.into(), line.join(" && ")));
    }

    fn next_id(self) -> u32 {
        self.count.update_value(|c| *c += 1);
        self.count.get_value()
    }

    fn tab(self, app: App) -> Tab {
        let id = self.next_id();
        self.owner.get_value().with(|| Tab {
            id,
            dirty: RwSignal::new(false),
            title: RwSignal::new(app.title()),
            app: StoredValue::new(app),
        })
    }

    pub fn open_tab(self, win: Win, app: App) {
        let tab = self.tab(app);
        win.tabs.update(|t| t.push(tab));
        win.current.set(tab.id);
        self.focus(win);
    }

    /// Another tab like the one in front.
    pub fn new_tab(self, win: Win) {
        if !win.kind.tabbed() {
            return;
        }
        let current = win.current.get_untracked();
        let app = win.tabs.with_untracked(|t| {
            t.iter()
                .find(|t| t.id == current)
                .map(|t| t.app.get_value())
        });
        self.open_tab(
            win,
            match app {
                Some(App::Files(folder)) => App::Files(folder),
                Some(App::Web(_) | App::Popup(_)) => App::Web(String::new()),
                _ => App::Terminal(None),
            },
        );
    }

    pub fn close_tab(self, win: Win, id: u32) {
        let Some(at) = win
            .tabs
            .with_untracked(|t| t.iter().position(|t| t.id == id))
        else {
            return;
        };
        if win.tabs.with_untracked(Vec::len) == 1 {
            return self.close(win);
        }
        if win.current.get_untracked() == id {
            let beside = if at == 0 { 1 } else { at - 1 };
            win.current.set(win.tabs.with_untracked(|t| t[beside].id));
        }
        win.tabs.update(|t| {
            t.remove(at);
        });
    }

    fn step_tab(self, win: Win, forward: bool) {
        let current = win.current.get_untracked();
        let next = win.tabs.with_untracked(|t| {
            let at = t.iter().position(|t| t.id == current)?;
            t.get(if forward { at + 1 } else { at.checked_sub(1)? })
                .map(|t| t.id)
        });
        if let Some(next) = next {
            win.current.set(next);
        }
    }

    fn step_window(self, forward: bool) {
        let open: Vec<_> = self
            .wins
            .get_untracked()
            .into_iter()
            .filter(|w| !w.minimised.get_untracked())
            .collect();
        if open.is_empty() {
            return;
        }
        let at = open
            .iter()
            .position(|w| self.focused.get_untracked() == Some(w.id))
            .unwrap_or(0);
        let next = if forward { at + 1 } else { at + open.len() - 1 };
        self.focus(open[next % open.len()]);
    }

    fn front(self) -> Option<Win> {
        let id = self.focused.get_untracked()?;
        self.wins
            .with_untracked(|w| w.iter().find(|w| w.id == id).copied())
    }

    /// Runs `focus` whenever this tab comes to the front or should take the
    /// keyboard back, unless a question or menu is open.
    pub fn on_front(self, win: Win, tab: Tab, focus: impl Fn() + Clone + 'static) {
        Effect::new(move |_| {
            self.wake.track();
            if self.focused.get() == Some(win.id) && win.current.get() == tab.id {
                // At once, so that no key typed right after is lost.
                if !input::covered() {
                    focus();
                }
                // Again if it was still hidden a moment ago. By now it may
                // be closed, or a click may have focused something inside.
                let focus = focus.clone();
                input::after_paint(move || {
                    let front = self.focused.get_untracked() == Some(win.id)
                        && win.current.get_untracked() == tab.id
                        && self
                            .wins
                            .with_untracked(|w| w.iter().any(|w| w.id == win.id));
                    if front && !input::covered() && !input::focus_within(win.id) {
                        focus();
                    }
                });
            }
        });
    }

    /// Clicking a button, or closing a menu or question, can leave the
    /// keyboard with nobody. Then shortcuts would silently stop working.
    pub fn settle(self) {
        input::after_paint(move || {
            if input::unfocused() && !input::covered() {
                self.wake.update(|n| *n += 1);
            }
        });
    }

    /// Shortcuts for tabs. True if the key was one.
    fn shortcut(self, ev: &web_sys::KeyboardEvent) -> bool {
        // The Mac's full screen shortcut would open the browser's own full
        // screen, which keeps Cmd+W for itself.
        let f = input::letter(ev) == "f" || ev.code() == "KeyF";
        if input::is_mac()
            && f
            && ev.meta_key()
            && ev.ctrl_key()
            && !ev.alt_key()
            && !ev.shift_key()
        {
            if !ev.repeat() {
                input::toggle_full_screen();
            }
            return true;
        }
        // Cmd+W, T and N reach the page in full screen only. They are always
        // answered, or the browser would close its own tab after all.
        let command =
            input::is_mac() && ev.meta_key() && !ev.ctrl_key() && !ev.alt_key() && !ev.shift_key();
        if command && let key @ ("w" | "t" | "n") = input::letter(ev).as_str() {
            if let Some(win) = self.front().filter(|_| !input::covered() && !ev.repeat()) {
                match key {
                    "w" => self.close_tab(win, win.current.get_untracked()),
                    "t" => self.new_tab(win),
                    _ if win.kind.tabbed() => self.start(win.kind),
                    _ => {}
                }
            }
            return true;
        }
        if input::covered() {
            return false;
        }
        if ev.key() == "Tab" && ev.alt_key() && !ev.ctrl_key() && !ev.meta_key() {
            self.switch(!ev.shift_key());
            return true;
        }
        let Some(win) = self.front() else {
            return false;
        };
        if ev.meta_key() && ev.ctrl_key() && !ev.alt_key() && !ev.shift_key() {
            match ev.key().as_str() {
                "ArrowLeft" => win.place.set(Place::Left),
                "ArrowRight" => win.place.set(Place::Right),
                "ArrowUp" => win.place.set(Place::Full),
                "ArrowDown" if win.place.get_untracked() != Place::Free => {
                    win.place.set(Place::Free)
                }
                "ArrowDown" => {
                    win.minimised.set(true);
                    self.focus_next();
                }
                _ => return false,
            }
            return true;
        }
        if !win.kind.tabbed() {
            return false;
        }
        let current = win.current.get_untracked();
        if ev.ctrl_key() && ev.shift_key() && !ev.alt_key() {
            match input::letter(ev).as_str() {
                "t" => self.new_tab(win),
                "w" => self.close_tab(win, current),
                _ => return false,
            }
            return true;
        }
        if ev.ctrl_key() && matches!(ev.key().as_str(), "PageUp" | "PageDown") {
            self.step_tab(win, ev.key() == "PageDown");
            return true;
        }
        let ids: Vec<_> = win
            .tabs
            .with_untracked(|t| t.iter().map(|t| t.id).collect());
        if ev.alt_key() && !ev.ctrl_key() && !ev.meta_key() && ids.len() > 1 {
            let digit = ev
                .code()
                .strip_prefix("Digit")
                .and_then(|d| d.parse::<usize>().ok());
            if let Some(id) = digit.and_then(|d| ids.get(d.checked_sub(1)?)) {
                win.current.set(*id);
                return true;
            }
        }
        false
    }

    /// Alt+Tab: most recently used first, as long as Alt is held.
    fn switch(self, forward: bool) {
        let (ids, at) = self.switcher.get_untracked().unwrap_or_else(|| {
            let mut wins = self.wins.get_untracked();
            wins.sort_by_key(|w| std::cmp::Reverse(w.z.get_untracked()));
            // With nothing in front, the first one is already a change.
            let start = if self.focused.get_untracked().is_some() {
                0
            } else {
                wins.len().saturating_sub(1)
            };
            (wins.iter().map(|w| w.id).collect(), start)
        });
        if !ids.is_empty() {
            let next = (at + if forward { 1 } else { ids.len() - 1 }) % ids.len();
            self.switcher.set(Some((ids, next)));
        }
    }

    fn end_switch(self, take: bool) {
        let Some((ids, at)) = self.switcher.get_untracked() else {
            return;
        };
        self.switcher.set(None);
        let win = self
            .wins
            .with_untracked(|w| w.iter().find(|w| w.id == ids[at]).copied());
        if let Some(win) = win.filter(|_| take) {
            self.raise(win);
        }
    }

    /// Asks for the server's name first: this affects everyone using it.
    fn power(self, off: bool) {
        spawn_local(async move {
            let name = self
                .info
                .with_untracked(|i| i.as_ref().map(|i| i.hostname.clone()))
                .unwrap_or_default();
            let (verb, note) = if off {
                (
                    "Power off",
                    "You cannot turn it on again from here. That needs its hosting panel or someone next to it.",
                )
            } else {
                (
                    "Restart",
                    "It will be unreachable for a while, and everything running on it stops.",
                )
            };
            let ask = Ask {
                title: format!("{verb} {name}?"),
                body: format!("{note}\n\nType {name} to confirm."),
                input: Some(String::new()),
                action: verb,
                danger: true,
                ..Ask::default()
            };
            match self.dialogs.ask(ask).await {
                Some(typed) if typed.trim() == name => {
                    self.admin(
                        verb,
                        &[format!(
                            "systemctl {}",
                            if off { "poweroff" } else { "reboot" }
                        )],
                    );
                }
                Some(_) => self
                    .dialogs
                    .tell("Nothing was done", "The name did not match.".into()),
                None => {}
            }
        });
    }

    /// Brings a window up, also out of the overview.
    pub fn raise(self, win: Win) {
        if self.overview.get_untracked() {
            self.overview.set(false);
        }
        // Already in front, but the click may have moved the keyboard away.
        if self.focused.get_untracked() == Some(win.id) {
            self.wake.update(|n| *n += 1);
        }
        self.focus(win);
    }

    fn toggle_overview(self) {
        let open = self.overview.get_untracked();
        let ready =
            self.info.with_untracked(Option::is_some) && self.lost.with_untracked(Option::is_none);
        if open || (ready && !input::covered()) {
            self.query.set(String::new());
            if !open {
                self.find_programs();
            }
            self.overview.set(!open);
        }
    }

    fn focus(self, win: Win) {
        win.minimised.set(false);
        if self.focused.get_untracked() != Some(win.id) {
            self.count.update_value(|c| *c += 1);
            win.z.set(self.count.get_value());
            self.focused.set(Some(win.id));
        }
    }

    fn focus_next(self) {
        let next = self
            .wins
            .get_untracked()
            .into_iter()
            .filter(|w| !w.minimised.get_untracked())
            .max_by_key(|w| w.z.get_untracked());
        self.focused.set(None);
        if let Some(next) = next {
            self.focus(next);
        }
    }

    pub fn before_close(self, win: Win, ask: impl Fn() -> bool + Send + Sync + 'static) {
        self.keepers.update_value(|k| {
            k.insert(win.id, Arc::new(ask));
        });
    }

    /// Fetches the list of installed programs again.
    fn find_programs(self) {
        spawn_local(async move {
            if let Ok(Reply::Programs(list)) = rpc::call(Call::Programs).await {
                self.installed.set(list);
            }
        });
    }

    pub fn start_program(self, program: Program) {
        self.overview.set(false);
        let Program {
            name,
            command,
            terminal,
            ..
        } = program;
        self.open(if terminal {
            App::Run(name, command)
        } else {
            App::Program(name, command)
        });
    }

    pub fn close(self, win: Win) {
        let keeper = self.keepers.with_value(|k| k.get(&win.id).cloned());
        if keeper.is_some_and(|may| !may()) {
            return;
        }
        spawn_local(async move {
            let tabs = win.tabs.with_untracked(Vec::len);
            if tabs > 1 {
                let ask = Ask {
                    title: format!("Close {tabs} tabs?"),
                    body: "Everything running in them will be stopped.".into(),
                    action: "Close tabs",
                    ..Ask::default()
                };
                let ask = if win.kind == Kind::Files {
                    Ask {
                        body: String::new(),
                        ..ask
                    }
                } else {
                    ask
                };
                if self.dialogs.ask(ask).await.is_none() {
                    return;
                }
            }
            if untrack(|| win.dirty()) {
                let ask = Ask {
                    title: "Close without saving?".into(),
                    body: "Your changes to this file will be lost.".into(),
                    action: "Discard changes",
                    danger: true,
                    ..Ask::default()
                };
                if self.dialogs.ask(ask).await.is_none() {
                    return;
                }
            }
            self.keepers.update_value(|k| {
                k.remove(&win.id);
            });
            self.wins.update(|list| list.retain(|w| w.id != win.id));
            self.focus_next();
        });
    }

    /// Windows of one app, oldest first.
    fn windows(self, kind: Kind) -> Vec<Win> {
        self.wins
            .with(|w| w.iter().filter(|w| w.kind == kind).copied().collect())
    }

    /// Like a dock icon: start the app, bring it up, or cycle its windows.
    pub fn launch(self, kind: Kind) {
        let open = untrack(|| self.windows(kind));
        let active = open
            .iter()
            .any(|w| self.focused.get_untracked() == Some(w.id));
        let z = |w: &&Win| w.z.get_untracked();
        let next = if active {
            open.iter().min_by_key(z)
        } else {
            open.iter().max_by_key(z)
        };
        match next {
            Some(win) => self.raise(*win),
            None if kind == Kind::Editor => self.new_text(),
            None => self.start(kind),
        }
    }

    fn start(self, kind: Kind) {
        let home = self
            .info
            .with_untracked(|i| i.as_ref().map_or("/".into(), |i| i.home.clone()));
        if let Some(app) = kind.fresh(home) {
            self.open(app);
        }
    }

    /// Asks for a name, then opens that file, creating it if needed.
    fn new_text(self) {
        self.overview.set(false);
        spawn_local(async move {
            let home = self
                .info
                .with_untracked(|i| i.as_ref().map_or(String::new(), |i| i.home.clone()));
            let ask = Ask {
                title: "Open or create a text file".into(),
                input: Some(format!("{}/untitled.txt", home.trim_end_matches('/'))),
                action: "Open",
                ..Ask::default()
            };
            let Some(path) = self.dialogs.ask(ask).await else {
                return;
            };
            let Some((folder, name)) = path
                .rsplit_once('/')
                .filter(|(_, n)| !matches!(*n, "" | "." | ".."))
            else {
                return self.dialogs.tell(
                    "Invalid name",
                    "Enter a full path, such as /home/me/notes.txt.".into(),
                );
            };
            let folder = if folder.is_empty() { "/" } else { folder };
            // Writing would empty an existing file, so look first.
            let result = match rpc::call(Call::ListDir {
                path: folder.into(),
            })
            .await
            {
                Ok(Reply::Dir { entries, .. }) if entries.iter().any(|e| e.name == name) => {
                    Ok(Reply::Done)
                }
                Ok(_) => {
                    let new = Call::WriteFile {
                        path: path.clone(),
                        content: String::new(),
                        expected_mtime: None,
                    };
                    rpc::call(new)
                        .await
                        .inspect(|_| self.changes.update(|n| *n += 1))
                }
                Err(e) => Err(e),
            };
            match result {
                Ok(_) => self.open(App::Editor(path)),
                Err(e) => self
                    .dialogs
                    .tell("Could not open the file", rpc::explain(&e)),
            }
        });
    }

    pub fn connected(self, info: Info) {
        let first = self.info.with_untracked(Option::is_none);
        let home = info.home.clone();
        self.info.set(Some(info));
        self.lost.set(None);
        if first {
            self.open(App::Files(home));
        }
        self.find_programs();
    }
}

#[component]
pub fn Desktop() -> impl IntoView {
    let desk = Desk {
        clip: RwSignal::new(None),
        dragging: RwSignal::new(None),
        undo: RwSignal::new(Vec::new()),
        changes: RwSignal::new(0),
        info: RwSignal::new(None),
        lost: RwSignal::new(None),
        focused: RwSignal::new(None),
        dialogs: Dialogs::new(),
        menu: RwSignal::new(None),
        wake: RwSignal::new(0),
        wins: RwSignal::new(Vec::new()),
        look: RwSignal::new(Look::load()),
        overview: RwSignal::new(false),
        query: RwSignal::new(String::new()),
        slots: RwSignal::new(Vec::new()),
        switcher: RwSignal::new(None),
        programs: RwSignal::new(Vec::new()),
        installed: RwSignal::new(Vec::new()),
        keepers: StoredValue::new(HashMap::new()),
        preview: RwSignal::new(None),
        count: StoredValue::new(0),
        owner: StoredValue::new(Owner::current().expect("components have an owner")),
    };
    rpc::on_lost(move |reason| {
        if desk.info.with_untracked(Option::is_some) {
            desk.lost.set(Some(reason));
        }
    });

    // The first window of a program started in a terminal brings up theirs.
    rpc::listen_screen(SHARED_SCREEN, move |event| {
        let list = match event {
            ScreenEvent::Windows(list) => list,
            ScreenEvent::Ended(_) => return,
            ScreenEvent::Over => Vec::new(),
        };
        let new = list.iter().any(|w| {
            desk.programs
                .with_untracked(|p| p.iter().all(|p| p.id != w.id))
        });
        let empty = list.is_empty();
        desk.programs.set(list);
        let app = App::Program("Linux Programs".into(), String::new());
        if new {
            desk.open(app);
        } else if empty {
            let theirs = |w: &Win| {
                w.tabs
                    .with_untracked(|t| t.iter().any(|t| t.app.with_value(|a| *a == app)))
            };
            if let Some(win) = desk.wins.get_untracked().into_iter().find(theirs) {
                desk.close(win);
            }
        }
    });

    // Set by Disconnect, which needs no second question.
    let leave = StoredValue::new(false);
    let leaving = Closure::<dyn FnMut(web_sys::BeforeUnloadEvent)>::new(
        move |ev: web_sys::BeforeUnloadEvent| {
            // Outside full screen Cmd+W closes the browser tab, and with it
            // everything running here. Browsers let a page ask first.
            let wins = desk.wins.get_untracked();
            let running = !wins.is_empty() && desk.lost.with_untracked(Option::is_none);
            if !leave.get_value() && (running || wins.iter().any(|w| untrack(|| w.dirty()))) {
                ev.prevent_default();
            }
        },
    );
    web_sys::window()
        .unwrap()
        .set_onbeforeunload(Some(leaving.into_js_value().unchecked_ref()));

    input::listen("keydown", move |ev: web_sys::KeyboardEvent| {
        if desk.shortcut(&ev) {
            ev.prevent_default();
            ev.stop_propagation();
        }
    });
    input::listen("click", move |_: web_sys::MouseEvent| desk.settle());
    Effect::new(move |_| {
        if desk.menu.with(Option::is_none) && desk.dialogs.idle() && !desk.overview.get() {
            desk.settle();
        }
    });
    overview::follow(desk);
    // On a Mac, one tap would also fire when switching apps with Cmd+Tab.
    input::on_double_tap("Meta", move || desk.toggle_overview());
    input::listen("keyup", move |ev: web_sys::KeyboardEvent| {
        if ev.key() == "Alt" {
            desk.end_switch(true);
        }
    });
    input::listen("blur", move |_: web_sys::Event| {
        if !input::has_focus() {
            desk.end_switch(false);
        }
    });
    // Dropped outside a target, browsers would open the file and leave.
    for name in ["dragover", "drop"] {
        input::listen(name, move |ev: web_sys::DragEvent| {
            let field = input::target(&ev).map(|t| t.closest("input, textarea"));
            if !matches!(field, Some(Ok(Some(_)))) {
                ev.prevent_default();
            }
        });
    }
    input::on_swipe(true, move |_, up| {
        if up != desk.overview.get_untracked() {
            desk.toggle_overview();
        }
    });
    // The arrangement is made for one size.
    input::listen("resize", move |_: web_sys::Event| {
        if desk.overview.get_untracked() {
            desk.overview.set(false);
        }
    });
    Effect::new(move |_| desk.look.get().apply());
    Effect::watch(move || desk.look.get(), |look, _, _| look.save(), false);
    input::on_swipe(false, move |target, forward| {
        if input::covered() {
            return;
        }
        let over = target.and_then(|t| t.closest(".window").ok().flatten());
        match over
            .and_then(|w| w.get_attribute("data-win"))
            .and_then(|id| id.parse::<u32>().ok())
        {
            Some(id) => {
                if let Some(win) = desk
                    .wins
                    .with_untracked(|w| w.iter().find(|w| w.id == id).copied())
                {
                    desk.focus(win);
                    desk.step_tab(win, forward);
                }
            }
            // Over the dock, the top bar or the background.
            None => desk.step_window(forward),
        }
    });
    // Apps answer right-clicks themselves. This is for everything left over.
    let context = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
        let Some(target) = input::target(&ev).filter(|_| !ev.default_prevented()) else {
            return;
        };
        // The browser's own menu has Copy, Paste and spelling for text.
        if matches!(
            target.closest("input, textarea, .logs, .login, .dialog"),
            Ok(Some(_))
        ) {
            return;
        }
        ev.prevent_default();
        if matches!(target.tag_name().as_str(), "BODY" | "HTML")
            && desk.info.with_untracked(Option::is_some)
        {
            let open = |kind: Kind| item(kind.look().0, true, move || desk.start(kind));
            let mut items: Vec<_> = [
                Kind::Files,
                Kind::Terminal,
                Kind::Web,
                Kind::Monitor,
                Kind::Services,
            ]
            .map(open)
            .into();
            items.push(item("Change Background…", true, move || {
                desk.launch(Kind::Settings)
            }));
            desk.show_menu(&ev, items);
        }
    });
    let _ = input::window()
        .add_event_listener_with_callback("contextmenu", context.into_js_value().unchecked_ref());

    let clock = RwSignal::new(String::new());
    spawn_local(async move {
        loop {
            let now = js_sys::Date::new_0();
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            clock.set(format!(
                "{} {}  {:02}:{:02}",
                MONTHS[now.get_month() as usize % 12],
                now.get_date(),
                now.get_hours(),
                now.get_minutes()
            ));
            gloo_timers::future::TimeoutFuture::new(5_000).await;
        }
    });

    let offline = move || desk.info.with(Option::is_none) || desk.lost.with(Option::is_some);
    let system = RwSignal::new(false);
    let calendar = RwSignal::new(false);
    let full = RwSignal::new(false);
    input::listen("fullscreenchange", move |_: web_sys::Event| {
        full.set(input::is_full_screen())
    });

    view! {
        <header class="topbar">
            <span class="left">
                <Show when=move || !offline()>
                    <button
                        class="system"
                        class:pressed=move || desk.overview.get()
                        title="All windows and apps. Or press Cmd twice, or swipe up with two fingers on the background"
                        on:click=move |_| desk.toggle_overview()
                    >
                        "Activities"
                    </button>
                </Show>
                <span>
                    {move || {
                        desk.info
                            .get()
                            .map(|i| format!("{}@{}", i.user, i.hostname))
                            .unwrap_or_else(|| "cssh desktop".into())
                    }}
                </span>
            </span>
            <button class="system clock" title="Calendar" on:click=move |_| calendar.set(true)>{clock}</button>
            <span class="right">
                <button
                    class="system"
                    title="Ctrl+Cmd+F on a Mac. In full screen, Cmd+W, Cmd+T and Cmd+N work on these windows instead of the browser"
                    on:click=move |_| input::toggle_full_screen()
                >
                    {move || if full.get() { "Exit Full Screen" } else { "Full Screen" }}
                </button>
                <Show when=move || !offline()>
                    <button class="system" aria-label="System menu" on:click=move |_| system.set(true)>
                        <svg viewBox="0 0 24 24" aria-hidden="true">
                            <path d="M12 4v8M7 7a7 7 0 1 0 10 0" />
                        </svg>
                    </button>
                </Show>
            </span>
        </header>
        <Show when=move || desk.info.with(Option::is_some)>
            <button
                class="desktop-icon"
                prop:inert=offline
                on:dblclick=move |_| desk.start(Kind::Files)
                on:keydown=move |ev| if ev.key() == "Enter" { desk.start(Kind::Files) }
            >
                <span class="glyph folder" aria-hidden="true"></span>
                "Home"
            </button>
            <nav class="dock" aria-label="Applications" prop:inert=offline>
                {Kind::ALL.map(|kind| view! { <DockIcon desk kind /> })}
                <button class="show-apps" aria-label="Show Apps" title="Show Apps" on:click=move |_| desk.toggle_overview()>
                    <svg viewBox="0 0 24 24" aria-hidden="true">
                        <path d="M6 6h.01M12 6h.01M18 6h.01M6 12h.01M12 12h.01M18 12h.01M6 18h.01M12 18h.01M18 18h.01" />
                    </svg>
                </button>
            </nav>
        </Show>
        <main prop:inert=offline class:overview=move || desk.overview.get()>
            <Show when=move || desk.overview.get()>
                <Shade desk />
            </Show>
            <For each=move || desk.wins.get() key=|w| w.id let:win>
                <Window desk win />
            </For>
            {move || desk.preview.get().map(|p| view! { <div class="preview" style=p.style()></div> })}
            <Show when=move || desk.overview.get()>
                <Picks desk />
            </Show>
        </main>
        <Switcher desk />
        <Show when=move || calendar.get()>
            <Calendar open=calendar />
        </Show>
        <Show when=move || system.get() && !offline()>
            <SystemMenu desk open=system leave />
        </Show>
        <Show when=offline>
            <Login desk />
        </Show>
        <MenuHost desk />
        <DialogHost dialogs=desk.dialogs />
    }
}

#[component]
fn SystemMenu(desk: Desk, open: RwSignal<bool>, leave: StoredValue<bool>) -> impl IntoView {
    let dark = Memo::new(move |_| desk.look.get().is_dark());
    let toggle = move |_| desk.look.update(|l| l.dark = Some(!l.is_dark()));
    view! {
        <div class="backdrop" on:click=move |_| open.set(false)></div>
        <div class="popover system-menu" on:keydown=move |ev| if ev.key() == "Escape" { open.set(false) }>
            {move || {
                desk.info
                    .get()
                    .map(|i| {
                        view! {
                            <strong>{format!("{}@{}", i.user, i.hostname)}</strong>
                            <span class="hint">{i.os}</span>
                        }
                    })
            }}
            <button aria-pressed=move || dark.get().to_string() class:on=move || dark.get() on:click=toggle>
                "Dark Style"
            </button>
            <button on:click=move |_| {
                open.set(false);
                desk.launch(Kind::Settings);
            }>"Settings"</button>
            <button on:click=move |_| {
                open.set(false);
                desk.power(false);
            }>"Restart Server…"</button>
            <button on:click=move |_| {
                open.set(false);
                desk.power(true);
            }>"Power Off Server…"</button>
            <button on:click=move |_| {
                // Unsaved changes still deserve the question.
                leave.set_value(!desk.wins.get_untracked().iter().any(|w| untrack(|| w.dirty())));
                let _ = web_sys::window().unwrap().location().reload();
            }>"Disconnect"</button>
        </div>
    }
}

#[component]
fn DockIcon(desk: Desk, kind: Kind) -> impl IntoView {
    let (label, class, path) = kind.look();
    let pinned = kind.pinned();
    let several = kind.tabbed();
    let menu = move || -> Vec<Item> {
        let open = untrack(|| desk.windows(kind));
        let new = several || (pinned && open.is_empty());
        let mut items: Vec<_> = open
            .iter()
            .map(|win| {
                let win = *win;
                let more = match win.tabs.with_untracked(Vec::len) {
                    0 | 1 => String::new(),
                    n => format!(" ({n} tabs)"),
                };
                item(
                    format!("{}{more}", untrack(|| win.title())),
                    true,
                    move || desk.raise(win),
                )
            })
            .collect();
        if new {
            items.push(item("New Window", true, move || desk.start(kind)));
        }
        if !open.is_empty() {
            let label = if open.len() == 1 {
                "Close"
            } else {
                "Close all"
            };
            items.push(item(label, true, move || {
                open.iter().for_each(|w| desk.close(*w))
            }));
        }
        items
    };
    let windows = Memo::new(move |_| desk.windows(kind).iter().map(|w| w.id).collect::<Vec<_>>());
    let active = move || {
        desk.focused
            .get()
            .is_some_and(|id| windows.with(|w| w.contains(&id)))
    };
    view! {
        <div class="slot" class:active=active class:hidden=move || !pinned && windows.with(Vec::is_empty)>
            <span class="dots" aria-hidden="true">
                {move || (0..windows.with(Vec::len).min(4)).map(|_| view! { <i></i> }).collect_view()}
            </span>
            <button
                class=format!("app-icon {class}")
                title=label
                aria-label=label
                on:click=move |ev| {
                    if several && (ev.ctrl_key() || ev.meta_key()) { desk.start(kind) } else { desk.launch(kind) }
                }
                on:auxclick=move |ev| if several && ev.button() == 1 { desk.start(kind) }
                on:contextmenu=move |ev| desk.show_menu(&ev, menu())
            >
                <svg viewBox="0 0 24 24" aria-hidden="true">
                    <path d=path />
                </svg>
            </button>
        </div>
    }
}

#[component]
fn Window(desk: Desk, win: Win) -> impl IntoView {
    // Pointer position and window area when a drag began, and the edges being
    // pulled: -1 is left or top, 1 is right or bottom. None moves the window.
    type Edges = Option<(i8, i8)>;
    let drag = StoredValue::new(None::<(f64, f64, (f64, f64, f64, f64), Edges)>);
    let begin = move |ev: PointerEvent, resize: Edges| {
        if ev.button() != 0 || ev.ctrl_key() {
            return;
        }
        if let Some(el) = ev
            .current_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        {
            let _ = el.set_pointer_capture(ev.pointer_id());
        }
        let at = (f64::from(ev.client_x()), f64::from(ev.client_y()));
        drag.set_value(Some((at.0, at.1, win.area.get_untracked(), resize)));
    };
    let end = move || {
        let Some((_, _, before, resize)) = drag.get_value() else {
            return;
        };
        drag.set_value(None);
        if resize.is_none()
            && let Some(place) = desk.preview.get_untracked()
        {
            desk.preview.set(None);
            // Leaving the edge later brings it back fully on screen.
            let ((x, y, w, h), (vw, vh)) = (before, input::viewport());
            win.area
                .set((x.min(vw - w).max(68.0), y.min(vh - h).max(30.0), w, h));
            win.place.set(place);
        }
    };
    let moved = move |ev: PointerEvent| {
        let Some((x0, y0, (x, y, w, h), resize)) = drag.get_value() else {
            return;
        };
        // The release can be missed when it happens outside the browser.
        if ev.buttons() == 0 {
            return end();
        }
        let (dx, dy) = (f64::from(ev.client_x()) - x0, f64::from(ev.client_y()) - y0);
        let (vw, vh) = input::viewport();
        let Some((across, down)) = resize else {
            let (cx, cy) = (x0 + dx, y0 + dy);
            if win.place.get_untracked() != Place::Free {
                // A click must not pull a window loose, only a real drag.
                if dx.hypot(dy) < 8.0 {
                    return;
                }
                // Back to its own size, with the pointer still on the title.
                let (px, py, pw, _) = untrack(|| win.rect());
                let area = (cx - w * ((x0 - px) / pw), cy - (y0 - py), w, h);
                win.area.set(area);
                win.place.set(Place::Free);
                drag.set_value(Some((cx, cy, area, None)));
                return;
            }
            // Keep enough of the title bar on screen to grab it again.
            win.area.set((
                (x + dx).clamp(200.0 - w, vw - 80.0),
                (y + dy).clamp(30.0, vh - 40.0),
                w,
                h,
            ));
            let target = if dx.hypot(dy) < 8.0 {
                None
            } else {
                Place::at(cx, cy)
            };
            if desk.preview.get_untracked() != target {
                desk.preview.set(target);
            }
            return;
        };
        // Pulling the left or top edge keeps the opposite edge in place.
        let (x, w) = match across {
            -1 => {
                let new = (w - dx).max(340.0);
                (x + w - new, new)
            }
            1 => (x, (w + dx).max(340.0)),
            _ => (x, w),
        };
        let (y, h) = match down {
            // Never under the top bar.
            -1 => {
                let new = (h - dy).min(y + h - 30.0).max(200.0);
                (y + h - new, new)
            }
            1 => (y, (h + dy).max(200.0)),
            _ => (y, h),
        };
        win.area.set((x, y, w, h));
    };
    let style = move || {
        let z = win.z.get();
        let place = win.place.get();
        let mut style = if place == Place::Free {
            let (x, y, w, h) = win.area.get();
            format!("z-index:{z};left:{x}px;top:{y}px;width:{w}px;height:{h}px")
        } else {
            format!("z-index:{z};{}", place.style())
        };
        // Shrunk by drawing only, so that terminals keep their size.
        if desk.overview.get() {
            let (x, y, ..) = win.rect();
            match desk
                .slots
                .with(|s| s.iter().find(|s| s.0 == win.id).map(|s| s.1))
            {
                Some(s) => {
                    style += &format!(
                        ";transform:translate({}px,{}px) scale({})",
                        s.x - x,
                        s.y - y,
                        s.scale
                    )
                }
                None => style += ";visibility:hidden",
            }
        }
        style
    };
    // The app's name stays the same while the title follows the front tab.
    let label = win.kind.look().0;
    let label = match win.kind {
        Kind::Editor | Kind::Logs | Kind::Viewer | Kind::Properties => untrack(|| win.title()),
        _ => label.to_owned(),
    };
    let tabbed = win.kind.tabbed();
    let many = Memo::new(move |_| win.tabs.with(Vec::len) > 1);
    let menu = move || {
        let mut items = vec![
            item("Minimise", true, move || {
                win.minimised.set(true);
                desk.focus_next();
            }),
            item(
                if win.place.get_untracked() == Place::Full {
                    "Restore"
                } else {
                    "Maximise"
                },
                true,
                move || win.toggle_full(),
            ),
            item("Tile Left", true, move || win.place.set(Place::Left)),
            item("Tile Right", true, move || win.place.set(Place::Right)),
            item("Close", true, move || desk.close(win)),
        ];
        if tabbed {
            items.insert(0, item("New Tab", true, move || desk.new_tab(win)));
        }
        items
    };
    let content = move |tab: Tab| match tab.app.get_value() {
        App::Files(path) => view! { <Files desk win tab path /> }.into_any(),
        App::Editor(path) => view! { <Editor desk tab path /> }.into_any(),
        App::Terminal(folder) => {
            let first = folder.map(|f| format!("cd {}", quote(&f)));
            view! { <TerminalApp desk win tab first /> }.into_any()
        }
        App::Run(_, command) => {
            view! { <TerminalApp desk win tab first=Some(command) /> }.into_any()
        }
        App::Program(_, command) => view! { <ProgramApp desk win tab command /> }.into_any(),
        App::Trash => view! { <Trash desk /> }.into_any(),
        App::Software => view! { <Software desk /> }.into_any(),
        App::Viewer(path) => view! { <Viewer desk win tab path /> }.into_any(),
        App::Usage(path) => view! { <Usage desk tab path /> }.into_any(),
        App::Properties(path) => view! { <Properties desk path /> }.into_any(),
        App::Monitor => view! { <Monitor desk win /> }.into_any(),
        App::Services => view! { <Services desk /> }.into_any(),
        App::Logs(name) => view! { <Logs name /> }.into_any(),
        App::Web(address) => {
            view! { <Web desk win tab start=WebStart::Address(address) /> }.into_any()
        }
        App::Popup(id) => view! { <Web desk win tab start=WebStart::Popup(id) /> }.into_any(),
        App::Settings => view! { <Settings desk /> }.into_any(),
    };
    view! {
        <section
            class="window"
            class:focused=move || desk.focused.get() == Some(win.id)
            class:placed=move || win.place.get() != Place::Free
            class:hidden=move || win.minimised.get() && !desk.overview.get()
            style=style
            aria-label=label
            data-win=win.id
            on:pointerdown=move |_| desk.focus(win)
        >
            <div
                class="titlebar"
                // Moving or resizing a window must not take the keyboard from it.
                on:mousedown=|ev| ev.prevent_default()
                on:pointerdown=move |ev| begin(ev, None)
                on:pointermove=moved
                on:pointerup=move |_| end()
                on:pointercancel=move |_| end()
                on:dblclick=move |_| win.toggle_full()
                on:contextmenu=move |ev| desk.show_menu(&ev, menu())
            >
                <span class="title">{move || if win.dirty() { "● " } else { "" }}{move || win.title()}</span>
                <div
                    on:pointerdown=move |ev| {
                        ev.stop_propagation();
                        desk.focus(win);
                    }
                    on:dblclick=|ev| ev.stop_propagation()
                >
                    {tabbed
                        .then(|| {
                            view! {
                                <button aria-label="New tab" title="New tab (Ctrl+Shift+T)" on:click=move |_| desk.new_tab(win)>
                                    "+"
                                </button>
                            }
                        })}
                    <button
                        aria-label="Minimise"
                        on:click=move |_| {
                            win.minimised.set(true);
                            desk.focus_next();
                        }
                    >
                        "–"
                    </button>
                    <button aria-label="Maximise" on:click=move |_| win.toggle_full()>
                        "□"
                    </button>
                    <button aria-label="Close" on:click=move |_| desk.close(win)>
                        "×"
                    </button>
                </div>
            </div>
            <Show when=move || many.get()>
                <div class="tabs" role="tablist" on:mousedown=|ev| ev.prevent_default()>
                    <For each=move || win.tabs.get() key=|t| t.id let:tab>
                        <div
                            class="tab"
                            class:active=move || win.current.get() == tab.id
                            role="tab"
                            aria-selected=move || (win.current.get() == tab.id).to_string()
                            title=move || tab.title.get()
                            on:click=move |_| win.current.set(tab.id)
                            on:auxclick=move |ev| if ev.button() == 1 { desk.close_tab(win, tab.id) }
                            on:contextmenu=move |ev| {
                                desk.show_menu(
                                    &ev,
                                    vec![
                                        item("New Tab", true, move || desk.new_tab(win)),
                                        item("Close Tab", true, move || desk.close_tab(win, tab.id)),
                                    ],
                                )
                            }
                        >
                            <span>{move || tab.title.get()}</span>
                            <button
                                aria-label="Close tab"
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    desk.close_tab(win, tab.id);
                                }
                            >
                                "×"
                            </button>
                        </div>
                    </For>
                </div>
            </Show>
            <div class="content">
                <For each=move || win.tabs.get() key=|t| t.id let:tab>
                    <div class="page" class:hidden=move || win.current.get() != tab.id>{content(tab)}</div>
                </For>
            </div>
            {[("n", 0, -1), ("s", 0, 1), ("w", -1, 0), ("e", 1, 0), ("nw", -1, -1), ("ne", 1, -1), ("sw", -1, 1), ("se", 1, 1)]
                .map(|(side, across, down)| {
                    view! {
                        <div
                            class=format!("grip {side}")
                            class:hidden=move || win.place.get() != Place::Free
                            on:mousedown=|ev| ev.prevent_default()
                            on:pointerdown=move |ev| begin(ev, Some((across, down)))
                            on:pointermove=moved
                            on:pointerup=move |_| end()
                            on:pointercancel=move |_| end()
                        ></div>
                    }
                })}
        </section>
    }
}
