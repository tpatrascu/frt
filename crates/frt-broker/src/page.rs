//! The page on which the user installs an app: the content of an offer as a prompt, and the answer as
//! choices. Which numbers its lines have follows from the manifest alone.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Duration;

use frt_package::{DatabaseDecl, DatabaseNeed, DatabaseSource, Manifest, Right, UnsupportedItem};

use crate::flow::{Access, Flows};
use crate::grants::{AppId, DatabaseId};
use crate::install::{Choices, Manager};
use crate::names::{MAX_PATHS, Names, app_name};
use crate::offer::{Offer, Update, stale};
use crate::proto::GrantChoices;
use crate::reconcile::store_grant;
use crate::shell_proto::{Choice, InstallChoice, InstallItem, Prompt, PromptKind, SpaceName};
use crate::state::find_app_by_identity;
use crate::{Broker, flow};

/// For as long as the user takes. The offer keeps its unpacked files until then.
const LONG: Duration = Duration::from_secs(24 * 60 * 60);
/// How often an offer is looked at, if something else changes each time.
const MAX_LOOKS: usize = 8;
/// Stands for an app that has no number yet. No real one gets there.
const NEW_APP: AppId = AppId::MAX;

/// What a line of the page is about.
enum Part<'a> {
    /// Everything that the app needs in a database.
    Database(&'a DatabaseDecl),
    Optional(&'a DatabaseDecl, &'a DatabaseNeed),
    Right(Right, bool),
}

/// What this version of FRT does not have is not among them.
fn parts<'a>(manifest: &'a Manifest, unavailable: &[UnsupportedItem]) -> Vec<Part<'a>> {
    let mut parts = Vec::new();
    for db in &manifest.databases {
        parts.push(Part::Database(db));
        let optional = db.optional.iter();
        let optional = optional.filter(|need| **need != DatabaseNeed::OwnQueries);
        parts.extend(optional.map(|need| Part::Optional(db, need)));
    }
    let rights = &manifest.rights;
    let is_there = |right: &&Right| !unavailable.contains(&UnsupportedItem::Right(**right));
    parts.extend(rights.needs.iter().map(|&right| Part::Right(right, false)));
    let optional = rights.optional.iter().filter(is_there);
    parts.extend(optional.map(|&right| Part::Right(right, true)));
    parts
}

/// The name of the section in the manifest is chosen by the app, so it is not shown.
fn database_text(db: &DatabaseDecl) -> String {
    match db.source {
        DatabaseSource::Defines { .. } => format!("{}, its own data", db.target.db_name),
        DatabaseSource::Uses(_) => format!("{} of {}", db.target.db_name, db.target.app_name),
    }
}

fn right_text(right: Right) -> String {
    let text = match right {
        Right::ThreeD => "draw 3D graphics",
        Right::Notifications => "show notifications",
        Right::Jit => "run code that it has written itself",
        Right::Background => "go on while nobody sees it",
    };
    text.to_owned()
}

/// For the settings.
pub(crate) fn rights_text(jit: bool, background: bool) -> Vec<String> {
    let rights = [(Right::Jit, jit), (Right::Background, background)];
    let allowed = rights.into_iter().filter(|(_, is_allowed)| *is_allowed);
    allowed.map(|(right, _)| right_text(right)).collect()
}

/// Of the developer, for one of these needs.
fn reason(manifest: &Manifest, needs: &[String]) -> Option<String> {
    let reasons = manifest.reasons.iter();
    let reasons = reasons.filter(|reason| needs.contains(&reason.need));
    let texts: Vec<_> = reasons.map(|reason| reason.text.as_str()).collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// All lines. `spaces` are those of each database that exists already.
fn items(
    offer: &Offer,
    spaces: &BTreeMap<DatabaseId, Vec<SpaceName>>,
    names: &Names,
) -> Vec<InstallItem> {
    let manifest = &offer.manifest;
    let parts = parts(manifest, offer.unavailable());
    let item = |(number, part): (usize, &Part)| {
        let mut item = InstallItem {
            number: number as u32,
            what: String::new(),
            reason: None,
            optional: true,
            chosen: true,
            spaces: vec![],
            first: None,
        };
        match part {
            Part::Database(db) => {
                let needs: Vec<_> = db.needs.iter().map(ToString::to_string).collect();
                let subjects: Vec<_> = db.needs.iter().map(DatabaseNeed::subject).collect();
                item.what = format!("{}: {}", database_text(db), needs.join("; "));
                item.reason = reason(manifest, &subjects);
                item.optional = false;
                item.first = offer.choices().databases[&db.name].spaces.clone();
                item.spaces = spaces.get(&db.target.id()).cloned().unwrap_or_default();
                // It may have been closed since, but the user can keep it.
                for &id in item.first.iter().flatten() {
                    if item.spaces.iter().all(|space| space.id != id) {
                        item.spaces.push(names.space((db.target.id(), id)));
                    }
                }
            }
            Part::Optional(db, need) => {
                let accepted = &offer.choices().databases[&db.name].accepted_optional;
                item.what = format!("{}: {need}", database_text(db));
                item.reason = reason(manifest, &[need.subject()]);
                item.chosen = accepted.contains(need);
            }
            Part::Right(right, is_optional) => {
                item.what = right_text(*right);
                item.reason = reason(manifest, &[right.as_str().to_owned()]);
                item.optional = *is_optional;
                item.chosen = !is_optional || is_allowed(offer.choices(), *right);
            }
        }
        item
    };
    parts.iter().enumerate().map(item).collect()
}

fn is_allowed(choices: &Choices, right: Right) -> bool {
    match right {
        Right::Jit => choices.allow_jit,
        Right::Background => choices.allow_background,
        Right::ThreeD | Right::Notifications => false,
    }
}

/// The answer was checked for the prompt already.
fn choices(offer: &Offer, chosen: &[InstallChoice]) -> Choices {
    let mut choices = offer.choices().clone();
    let parts = parts(&offer.manifest, offer.unavailable());
    for (number, part) in parts.iter().enumerate() {
        let chosen = chosen.iter().find(|item| item.number == number as u32);
        match part {
            Part::Database(db) => {
                if let Some(chosen) = chosen
                    && let Some(choice) = choices.databases.get_mut(&db.name)
                {
                    choice.spaces.clone_from(&chosen.spaces);
                }
            }
            Part::Optional(db, need) => {
                if let Some(choice) = choices.databases.get_mut(&db.name) {
                    choice.accepted_optional.retain(|other| other != *need);
                    if chosen.is_some() {
                        choice.accepted_optional.push((*need).clone());
                    }
                }
            }
            Part::Right(Right::Jit, _) => choices.allow_jit = chosen.is_some(),
            Part::Right(Right::Background, _) => choices.allow_background = chosen.is_some(),
            Part::Right(..) => {}
        }
    }
    choices
}

/// What the app could do if the user allows everything on the page.
fn whole_access(manifest: &Manifest) -> io::Result<Vec<Access>> {
    let access = |db: &DatabaseDecl| {
        let optional = db.optional.iter();
        let optional = optional.filter(|need| **need != DatabaseNeed::OwnQueries);
        let all = GrantChoices {
            spaces: None,
            accepted_optional: optional.map(ToString::to_string).collect(),
            explicit_tables: vec![],
            passed_on_name: None,
        };
        let rights = store_grant(Some(db), &all, None)?;
        Ok(Access::new(db.target.id(), &rights))
    };
    manifest.databases.iter().map(access).collect()
}

/// What the page needs from the worker.
struct Known {
    app: Option<AppId>,
    rights: flow::Rights,
    names: Names,
    spaces: BTreeMap<DatabaseId, Vec<SpaceName>>,
}

impl Known {
    fn of(manager: &Manager, publisher: &[u8; 32], name: &str) -> io::Result<Self> {
        let (rights, names) = (manager.rights()?, manager.names());
        let mut spaces: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for &(db, id) in rights.spaces.keys() {
            spaces.entry(db).or_default().push(names.space((db, id)));
        }
        Ok(Self {
            app: find_app_by_identity(&manager.state, publisher, name).map(|app| app.id),
            rights,
            names,
            spaces,
        })
    }
}

fn prompt(offer: &Offer, mut known: Known) -> io::Result<Prompt> {
    let app = &offer.manifest.app;
    let id = known.app.unwrap_or(NEW_APP);
    let before = Flows::of(&known.rights);
    let access = whole_access(&offer.manifest)?;
    known.rights.apps.insert(id, access);
    known.names.apps.insert(id, app.name.clone());
    let after = Flows::of(&known.rights);
    let ways = after.new_since(&before);
    let paths = ways.iter().take(MAX_PATHS);
    let unavailable = offer.unavailable().iter();
    Ok(Prompt {
        number: 0,
        app: app_name(known.app.unwrap_or(0), &app.name),
        publisher: app.publisher.to_vec(),
        launch: None,
        kind: PromptKind::Install {
            version: app.version,
            previous: offer.previous_version(),
            is_new_publisher: offer.new_publisher(),
            items: items(offer, &known.spaces, &known.names),
            unavailable: unavailable.map(ToString::to_string).collect(),
        },
        reason: None,
        paths: paths.map(|way| known.names.path(way)).collect(),
        more: ways.len().saturating_sub(MAX_PATHS) as u32,
        may_miss_paths: !known.rights.is_complete,
    })
}

impl Broker {
    /// Show the user what is in a package, and install it if they agree. An update that needs nothing
    /// new is installed without a question. `None` if the user does not want it.
    ///
    /// This waits for the user, so it needs a thread of its own.
    pub fn install(&self, path: impl AsRef<Path>) -> io::Result<Option<AppId>> {
        let mut offer = match self.update(path)? {
            Update::Installed(app) => return Ok(Some(app)),
            Update::Offer(offer) => *offer,
        };
        let mut agreed = None;
        // Something else can change while the user reads. They are asked again only if the page would
        // be another one.
        for _ in 0..MAX_LOOKS {
            let app = &offer.manifest.app;
            let (publisher, name) = (app.publisher, app.name.clone());
            let known = self.manage(move |manager| Known::of(manager, &publisher, &name))?;
            let page = prompt(&offer, known)?;
            let items = match agreed.take() {
                Some((shown, items)) if shown == page => items,
                _ => match self.ask_about(page.clone())? {
                    Some(items) => items,
                    None => return offer.decline().map(|()| None),
                },
            };
            let choices = choices(&offer, &items);
            match self.accept_current(offer, choices)? {
                Ok(app) => return Ok(Some(app)),
                Err(old) => offer = self.offer_again(*old)?,
            }
            agreed = Some((page, items));
        }
        Err(stale())
    }

    /// `None` if the user does not want it.
    fn ask_about(&self, page: Prompt) -> io::Result<Option<Vec<InstallChoice>>> {
        let question = self.ask(page).ok_or_else(|| {
            io::Error::other("nobody can be asked, or there is too much on the page")
        })?;
        Ok(match question.wait(LONG) {
            Some(Choice::Install { items }) => Some(items),
            _ => None,
        })
    }
}
