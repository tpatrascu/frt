//! Our own pages: where the user chooses an app, and the settings.
//!
//! The settings show what the broker knows. Spaces, people, computers and the network are in
//! [`crate::sharing`].

use std::sync::Arc;

use frt_ui::paint::MarkPainter;

use crate::ask::Question;
use crate::chrome::{Line, Look, ROW, TEXT, clean, clean_text, field_width, text_width};
use crate::field::Field;
use crate::layout::PaneNo;
use crate::prompt::{key_text, path_text, space_name, wrap};
use crate::qr::Qr;
use crate::service::{Page, Service};
use crate::sharing::{Do, SpaceKey, What, write_shared};
use crate::shell_proto::{AppInfo, AppName, GrantInfo, NamedBy, Path};

/// What one of our pages is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// All apps, and the windows from before.
    Start,
    Settings,
    App(u64),
    Paths,
    // The rest is in `sharing.rs`.
    Spaces,
    Space(SpaceKey),
    /// For which app.
    NewSpace,
    /// In this database.
    NewSpaceIn([u8; 32]),
    Invite(SpaceKey),
    Join,
    Name(What),
    Computers,
    Computer([u8; 32]),
    /// The code of a new computer goes in here.
    PairWith,
    Pair,
    Network,
}

/// What a line of a page does.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Act {
    Nothing,
    Start(AppName),
    /// Of a pane that has the app already.
    Go(PaneNo),
    /// A window that was closed.
    Reopen(usize),
    Show(View),
    /// The user has to say it twice, because an app does not get this back by itself.
    AskToRevoke(u64),
    Revoke(u64),
    AllowAgain(String),
    Do(Do),
}

/// All ways that data can take now.
#[derive(Default)]
pub(crate) struct Paths {
    pub all: Vec<Path>,
    /// Some may be missing.
    pub is_complete: bool,
}

/// Writes the lines of a page.
pub(crate) struct Lines<'a> {
    lines: Vec<Line>,
    acts: Vec<Act>,
    painter: &'a mut MarkPainter,
    width: f64,
    field_width: f64,
}

impl Lines<'_> {
    pub fn add(&mut self, text: &str, note: &str, act: Act) {
        self.add_with(text, note, act, Look::Text);
    }

    pub fn add_with(&mut self, text: &str, note: &str, act: Act, look: Look) {
        self.lines.push(Line {
            text: text.into(),
            note: note.into(),
            is_button: act != Act::Nothing,
            look,
        });
        self.acts.push(act);
    }

    /// The part of it that fits, and the place of the cursor.
    pub fn fit_field(&mut self, field: &Field) -> (String, i32) {
        let painter = &mut *self.painter;
        let measure = &mut |text: &str| painter.width(text, TEXT, false);
        let (text, cursor) = field.shown(self.field_width, measure);
        (text, cursor.round() as i32)
    }

    pub fn picture(&mut self, qr: &Arc<Qr>) {
        let width = self.width as i32;
        for line in 0..qr.lines(width, ROW) {
            let text = match line {
                0 => "The same as a picture, for the camera of another device",
                _ => "",
            };
            let qr = Arc::clone(qr);
            self.add_with(text, "", Act::Nothing, Look::Picture { qr, line });
        }
    }

    pub fn bar(&mut self, percent: u8) {
        let text = format!("{percent} % is here");
        self.add_with(&text, "", Act::Nothing, Look::Bar(percent));
    }

    pub fn heading(&mut self, text: &str) {
        self.add(text, "", Act::Nothing);
    }

    /// A text that may need more than one line.
    pub fn text(&mut self, text: String) {
        // Lines that are not buttons have bold letters.
        let painter = &mut *self.painter;
        let lines = wrap(
            &[(text, true)],
            TEXT,
            self.width,
            &mut |text, size, bold| painter.width(text, size, bold),
        );
        for line in lines {
            let text: String = line.into_iter().map(|(_, (text, _))| text).collect();
            self.heading(&text);
        }
    }
}

fn size_text(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    match bytes {
        _ if bytes >= 1024 * MIB && bytes.is_multiple_of(1024 * MIB) => {
            format!("{} GiB", bytes / (1024 * MIB))
        }
        _ => format!("{} MiB", bytes / MIB),
    }
}

impl Service {
    /// Bring what is on all pages up to date.
    pub(crate) fn write_pages(&mut self) {
        let mut pages = std::mem::take(&mut self.pages);
        for page in pages.values_mut() {
            let width = text_width(page.width);
            let mut to = Lines {
                lines: Vec::new(),
                acts: Vec::new(),
                painter: &mut self.painter,
                width,
                field_width: field_width(page.width),
            };
            if let Some(message) = &page.message {
                to.text(message.clone());
            }
            match page.view {
                View::Start => {
                    let of_app = |app: u64| {
                        let mut panes = self.panes.iter();
                        let pane = panes.find(|(_, open)| open.slot.app == app);
                        pane.map(|(&number, _)| number)
                    };
                    write_start(&mut to, page, &self.apps, of_app);
                    if page.slot.is_none() {
                        if !self.closed.is_empty() {
                            to.heading("Closed windows");
                        }
                        for (at, window) in self.closed.iter().enumerate() {
                            let names = window.slots().into_iter().map(|it| it.name);
                            let names: Vec<_> = names.collect();
                            to.add(&names.join(", "), "", Act::Reopen(at));
                        }
                        to.heading("More");
                        to.add("Spaces", "", Act::Show(View::Spaces));
                        to.add("Settings", "", Act::Show(View::Settings));
                    }
                }
                View::Settings => {
                    to.add("Back", "", Act::Show(View::Start));
                    to.heading("What each app may do");
                    if self.apps.is_empty() {
                        to.heading("None is installed");
                    }
                    for app in &self.apps {
                        let version = format!("version {}", app.version);
                        let act = Act::Show(View::App(app.app.id));
                        to.add(&clean(&app.app.text), &version, act);
                    }
                    to.heading("What could get to others");
                    let act = Act::Show(View::Paths);
                    to.add("All ways that data can take", "", act);
                    to.heading("You and others");
                    to.add("Spaces", "", Act::Show(View::Spaces));
                    let me = self.shared.me.as_deref().map_or("none yet".into(), clean);
                    to.add("Your name", &me, Act::Show(View::Name(What::Me)));
                    to.add("Your computers", "", Act::Show(View::Computers));
                    to.add("Network", "", Act::Show(View::Network));
                }
                View::App(id) => {
                    to.add("Back", "", Act::Show(View::Settings));
                    let app = self.apps.iter().find(|app| app.app.id == id);
                    match app {
                        Some(app) => write_app(&mut to, page, app),
                        None => to.heading("It is not installed"),
                    }
                }
                View::Paths => {
                    to.add("Back", "", Act::Show(View::Settings));
                    match &page.paths {
                        None => to.heading("The broker is looking for them"),
                        Some(paths) => write_paths(&mut to, paths),
                    }
                }
                _ => write_shared(&mut to, page, &self.shared),
            }
            (page.lines, page.acts) = (to.lines, to.acts);
            page.first = page.first.min(page.lines.len().saturating_sub(1));
        }
        self.pages = pages;
        for open in self.panes.values_mut() {
            open.status = self.shared.title(open.slot.app);
        }
    }

    /// Texts are cut into lines for the width of their pane.
    pub(crate) fn measure_pages(&mut self) {
        let mut has_changed = false;
        for window in self.layout.windows().values() {
            for it in window.arrange().panes {
                if let Some(page) = self.pages.get_mut(&it.pane)
                    && page.width != it.content.width
                {
                    page.width = it.content.width;
                    has_changed = true;
                }
            }
        }
        if has_changed {
            self.write_pages();
        }
    }

    /// Go to another page in the same pane, or read this one again.
    pub(crate) fn show_view(&mut self, pane: PaneNo, view: View) {
        let Some(page) = self.pages.get(&pane) else {
            return;
        };
        let is_new = page.view != view;
        if is_new {
            self.end_visit(pane);
        }
        let Some(page) = self.pages.get_mut(&pane) else {
            return;
        };
        if is_new {
            (page.view, page.first, page.wheel) = (view, 0, 0.0);
            (page.grants, page.paths, page.message) = (None, None, None);
            page.name = match view {
                View::Start => "New tab".into(),
                _ => view.shared_name().unwrap_or("Settings").into(),
            };
        }
        page.revokes = None;
        if is_new {
            self.begin_visit(pane);
        }
        match view {
            View::Start => self.broker.ask(Question::Apps),
            View::Settings => {
                self.broker.ask(Question::Apps);
                self.read_shared(pane);
            }
            View::App(app) => {
                self.broker.ask(Question::Apps);
                self.broker.ask(Question::Grants(app));
            }
            View::Paths => self.broker.ask(Question::Paths),
            _ => self.read_shared(pane),
        }
    }

    /// Something is different now, so all pages that show it need it again.
    pub(crate) fn read_pages_again(&mut self) {
        // The titles of all panes need them too.
        self.read_spaces();
        if self.pages.is_empty() {
            return;
        }
        self.broker.ask(Question::Apps);
        let views: Vec<_> = self
            .pages
            .iter()
            .map(|(&at, page)| (at, page.view))
            .collect();
        for (pane, view) in views {
            match view {
                View::App(app) => self.broker.ask(Question::Grants(app)),
                View::Paths => self.broker.ask(Question::Paths),
                View::Start => {}
                _ => self.read_shared(pane),
            }
        }
    }

    pub(crate) fn on_grants(&mut self, app: u64, grants: Option<Vec<GrantInfo>>) {
        for page in self.pages.values_mut() {
            if page.view == View::App(app) {
                page.message = match grants {
                    Some(_) => None,
                    None => Some("The broker does not say what it may do".into()),
                };
                page.grants.clone_from(&grants);
            }
        }
    }

    pub(crate) fn on_paths(&mut self, all: &[Path], is_complete: bool) {
        for page in self.pages.values_mut() {
            if page.view == View::Paths {
                page.paths = Some(Paths {
                    all: all.to_vec(),
                    is_complete,
                });
            }
        }
    }

    /// The user has pressed a line of the settings.
    pub(crate) fn act_in_settings(&mut self, pane: PaneNo, act: Act) {
        let Some(page) = self.pages.get_mut(&pane) else {
            return;
        };
        match (act, page.view) {
            (Act::Show(view), _) => self.show_view(pane, view),
            (Act::Do(act), _) => self.act_in_shared(pane, act),
            (Act::AskToRevoke(grant), _) => page.revokes = Some(grant),
            (Act::Revoke(grant), View::App(app)) => {
                page.revokes = None;
                self.broker.ask(Question::Revoke { app, grant });
            }
            (Act::AllowAgain(item), View::App(app)) => {
                self.broker.ask(Question::AllowAgain { app, item });
            }
            _ => {}
        }
    }
}

fn write_start(
    to: &mut Lines<'_>,
    page: &Page,
    apps: &[AppInfo],
    of_app: impl Fn(u64) -> Option<PaneNo>,
) {
    let note = |app| match page.starts == Some(app) {
        true => "is starting",
        false => "",
    };
    if let Some(slot) = &page.slot {
        to.add(&slot.name, "is not running", Act::Nothing);
        let app = AppName {
            id: slot.app,
            text: slot.name.clone(),
            by: NamedBy::Itself,
        };
        to.add("Start it", note(slot.app), Act::Start(app));
        return;
    }
    to.heading("Apps");
    if apps.is_empty() {
        to.heading("None is installed");
    }
    for app in apps {
        let name = clean(&app.app.text);
        match of_app(app.app.id) {
            Some(pane) => to.add(&name, "is open", Act::Go(pane)),
            None => to.add(&name, note(app.app.id), Act::Start(app.app.clone())),
        }
    }
}

fn write_app(to: &mut Lines<'_>, page: &Page, app: &AppInfo) {
    let version = format!("version {}", app.version);
    to.add(&clean(&app.app.text), &version, Act::Nothing);
    to.text(format!("Signed with the key {}", key_text(&app.publisher)));
    let limits = &app.limits;
    to.text(format!(
        "It gets at most {} of memory and {} threads, and {} % of the usual share of the processor.",
        size_text(limits.memory_bytes),
        limits.threads,
        limits.cpu_weight,
    ));
    for right in &app.rights {
        to.text(format!("It may: {}", clean_text(right)));
    }
    let grants = page.grants.as_deref();
    if grants.is_some_and(<[_]>::is_empty) {
        to.heading("It may use no data");
    }
    for grant in grants.unwrap_or_default() {
        to.text(format!("It may: {}", clean_text(&grant.needs)));
        to.text(match &grant.spaces {
            None => "Everywhere, also where you join later".into(),
            Some(spaces) => {
                let names: Vec<_> = spaces.iter().map(space_name).collect();
                format!("Only in {}", names.join(", "))
            }
        });
        if page.revokes == Some(grant.id) {
            to.add("Really take it away?", "for good", Act::Revoke(grant.id));
        } else {
            to.add("Take this away", "", Act::AskToRevoke(grant.id));
        }
    }
    if !app.refused.is_empty() {
        to.heading("You have refused");
    }
    for item in &app.refused {
        to.text(clean_text(item));
        let act = Act::AllowAgain(item.clone());
        to.add("Let it ask again", "", act);
    }
}

fn write_paths(to: &mut Lines<'_>, paths: &Paths) {
    if paths.all.is_empty() && paths.is_complete {
        to.text("No app can bring data to somebody who does not see it anyway.".into());
    }
    for path in &paths.all {
        let text = path_text(path).into_iter().map(|(text, _)| text);
        to.text(text.collect());
    }
    if !paths.is_complete {
        to.text("There may be more, because not all data is open yet.".into());
    }
}
