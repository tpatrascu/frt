//! Names in the words of the UI service, and how they fit into one message.
//!
//! A short form of its number stands for a space that its owners have not named. The same holds for a
//! person without a name. Names are only claims, so two of them can be the same. Then the number of the
//! space is there too, and the UI service shows a part of the key of a person.

use std::collections::BTreeMap;

use frt_ipc::wire::EncodeError;
use frt_ipc::{Encoder, MAX_PAYLOAD_BYTES};
use frt_package::format_hex_32;
use frt_sync::crypto::PersonKey;
use frt_sync::names::Name;

use crate::flow::{SpaceKey, Way};
use crate::grants::{AppId, DatabaseId};
use crate::shell_proto::shell::VERSION;
use crate::shell_proto::{
    AppName, GrantInfo, NamedBy, Path, PersonName, Prompt, PromptKind, SpaceName,
};

/// Of a name, in characters.
pub const MAX_NAME: usize = 64;
/// If a message is too long, all names in it become shorter, down to this.
const SHORTEST_NAME: usize = 8;
/// In a prompt.
pub const MAX_PATHS: usize = 5;
/// In a path. The others are only counted.
pub const MAX_PEOPLE: usize = 10;
/// Of the reason that an app gives, in characters.
pub const MAX_REASON: usize = 200;
/// Of a text that lists rights, in characters.
const MAX_NEEDS: usize = 4_000;
/// What a message needs besides its content.
const MAX_CONTENT: usize = MAX_PAYLOAD_BYTES - 64;

pub fn app_name(id: u64, name: &str) -> AppName {
    let mut text = name.to_owned();
    cut(&mut text, MAX_NAME);
    AppName {
        id,
        text,
        by: NamedBy::Itself,
    }
}

/// Of a space in this database that has no name.
pub fn space_name(database: &str, id: u64) -> SpaceName {
    let number = format!(" {:08x}", id >> 32);
    let mut text = database.to_owned();
    cut(&mut text, MAX_NAME - number.len());
    SpaceName {
        id,
        text: text + &number,
        by: NamedBy::Itself,
    }
}

pub fn person_name(key: &PersonKey) -> PersonName {
    PersonName {
        key: key.0.to_vec(),
        text: format_hex_32(&key.0)[..8].to_owned(),
        by: NamedBy::Itself,
        same: false,
    }
}

/// What a space and its members are called by themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SpaceNames {
    pub name: Option<Name>,
    pub people: BTreeMap<PersonKey, Option<Name>>,
}

/// What everything is called.
#[derive(Debug, Default)]
pub struct Names {
    pub apps: BTreeMap<AppId, String>,
    pub databases: BTreeMap<DatabaseId, String>,
    pub spaces: BTreeMap<SpaceKey, SpaceNames>,
    /// What the user calls others.
    pub people: BTreeMap<PersonKey, String>,
}

/// Names that differ only in this look the same to somebody in a hurry.
fn looks(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl Names {
    /// If another space here has the same name, the number is there too.
    pub fn space(&self, key: SpaceKey) -> SpaceName {
        let (database, id) = key;
        let named = |key| self.spaces.get(key).and_then(|space| space.name.as_ref());
        let Some(name) = named(&key) else {
            let name = self.databases.get(&database);
            return space_name(name.map_or("?", String::as_str), id);
        };
        let look = looks(name.as_str());
        let mut others = self.spaces.keys().filter(|&other| *other != key);
        let is_same = others.any(|other| named(other).is_some_and(|n| looks(n.as_str()) == look));
        let text = if is_same {
            space_name(name.as_str(), id).text
        } else {
            name.to_string()
        };
        SpaceName {
            id,
            text,
            by: NamedBy::Owner,
        }
    }

    /// Without looking at the others in the space.
    fn person_alone(&self, space: &SpaceKey, key: &PersonKey) -> PersonName {
        let named = |text: String, by| PersonName {
            key: key.0.to_vec(),
            text,
            by,
            same: false,
        };
        if let Some(given) = self.people.get(key) {
            return named(given.clone(), NamedBy::User);
        }
        let people = self.spaces.get(space).map(|space| &space.people);
        match people.and_then(|people| people.get(key)?.as_ref()) {
            Some(name) => named(name.to_string(), NamedBy::Itself),
            None => person_name(key),
        }
    }

    /// The members of a space.
    pub fn members(&self, space: SpaceKey) -> Vec<PersonName> {
        let people = self.spaces.get(&space).map(|space| &space.people);
        let keys = people.into_iter().flat_map(BTreeMap::keys);
        let mut all: Vec<_> = keys.map(|key| self.person_alone(&space, key)).collect();
        let mut counts = BTreeMap::new();
        for person in &all {
            *counts.entry(looks(&person.text)).or_insert(0) += 1;
        }
        for person in &mut all {
            person.same = counts[&looks(&person.text)] > 1;
        }
        all
    }

    /// In the words of the UI service.
    pub fn path(&self, way: &Way<'_>) -> Path {
        let app = |id: &AppId| app_name(*id, self.apps.get(id).map_or("?", String::as_str));
        let members = self.members(way.to);
        let person = |key: &PersonKey| {
            let known = members.iter().find(|one| one.key == key.0);
            known.map_or_else(|| self.person_alone(&way.to, key), PersonName::clone)
        };
        let shown = way.seen_by.iter().take(MAX_PEOPLE);
        Path {
            from: self.space(way.from),
            to: self.space(way.to),
            through: way.through.iter().map(app).collect(),
            seen_by: shown.map(person).collect(),
            more: way.seen_by.len().saturating_sub(MAX_PEOPLE) as u32,
        }
    }
}

/// So many characters at most. The last one then says that something is missing.
fn cut(text: &mut String, max: usize) {
    if text.char_indices().nth(max).is_some() {
        let end = text.char_indices().nth(max.saturating_sub(1));
        text.truncate(end.map_or(0, |(at, _)| at));
        text.push('…');
    }
}

/// Something with names that has to fit into one message.
pub trait Named {
    fn for_each_name(&mut self, change: &mut dyn FnMut(&mut String));
    /// The limits that always hold.
    fn trim(&mut self) {}
    /// Leave something out that is only counted then. `false` if there is nothing left.
    fn leave_out(&mut self) -> bool {
        false
    }
    fn write(&self, to: &mut Encoder) -> Result<(), EncodeError>;
}

/// Make it fit. `false` if it cannot.
pub fn fit(content: &mut impl Named) -> bool {
    let fits = |content: &dyn Named| {
        let mut encoder = Encoder::with_max_bytes(MAX_CONTENT);
        content.write(&mut encoder).is_ok()
    };
    content.trim();
    let mut max = MAX_NAME;
    content.for_each_name(&mut |name| cut(name, max));
    while !fits(content) {
        if max > SHORTEST_NAME {
            max /= 2;
            content.for_each_name(&mut |name| cut(name, max));
        } else if !content.leave_out() {
            return false;
        }
    }
    true
}

impl Named for Path {
    fn for_each_name(&mut self, change: &mut dyn FnMut(&mut String)) {
        let spaces = [&mut self.from, &mut self.to].into_iter();
        let names = spaces.map(|space| &mut space.text);
        let names = names.chain(self.through.iter_mut().map(|app| &mut app.text));
        let people = self.seen_by.iter_mut().map(|person| &mut person.text);
        names.chain(people).for_each(change);
    }

    fn trim(&mut self) {
        let more = self.seen_by.len().saturating_sub(MAX_PEOPLE);
        self.seen_by.truncate(MAX_PEOPLE);
        self.more = self.more.saturating_add(more as u32);
    }

    fn write(&self, to: &mut Encoder) -> Result<(), EncodeError> {
        self.encode_for(VERSION, to)
    }
}

impl Named for GrantInfo {
    fn for_each_name(&mut self, change: &mut dyn FnMut(&mut String)) {
        let spaces = self.spaces.iter_mut().flatten();
        spaces.map(|space| &mut space.text).for_each(change);
    }

    fn trim(&mut self) {
        cut(&mut self.needs, MAX_NEEDS);
    }

    fn write(&self, to: &mut Encoder) -> Result<(), EncodeError> {
        self.encode_for(VERSION, to)
    }
}

impl Named for Prompt {
    fn for_each_name(&mut self, change: &mut dyn FnMut(&mut String)) {
        change(&mut self.app.text);
        match &mut self.kind {
            PromptKind::Item { spaces, .. } => {
                spaces.iter_mut().for_each(|space| change(&mut space.text));
            }
            PromptKind::Grows { space, who, .. } => {
                change(&mut space.text);
                change(&mut who.text);
            }
            PromptKind::Install { items, .. } => {
                let spaces = items.iter_mut().flat_map(|item| &mut item.spaces);
                spaces.for_each(|space| change(&mut space.text));
            }
        }
        for path in &mut self.paths {
            path.for_each_name(change);
        }
    }

    fn trim(&mut self) {
        let more = self.paths.len().saturating_sub(MAX_PATHS);
        self.paths.truncate(MAX_PATHS);
        self.more = self.more.saturating_add(more as u32);
        self.paths.iter_mut().for_each(Path::trim);
        if let Some(reason) = &mut self.reason {
            cut(reason, MAX_REASON);
        }
        match &mut self.kind {
            PromptKind::Item { needs, .. } => cut(needs, MAX_NEEDS),
            PromptKind::Grows { .. } => {}
            // Whatever the user agrees to is on the page. If that is too much, there is no page.
            PromptKind::Install { items, .. } => {
                let reasons = items.iter_mut().filter_map(|item| item.reason.as_mut());
                reasons.for_each(|reason| cut(reason, MAX_REASON));
            }
        }
    }

    fn leave_out(&mut self) -> bool {
        let is_left = self.paths.pop().is_some();
        self.more = self.more.saturating_add(is_left.into());
        is_left
    }

    fn write(&self, to: &mut Encoder) -> Result<(), EncodeError> {
        self.encode_for(VERSION, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_proto::ShellPromptReply;
    use crate::shell_proto::shell::Reply;
    use crate::state::MAX_GRANT_SPACES;

    /// Each character needs four bytes.
    fn long() -> String {
        "𝔸".repeat(500)
    }

    fn space(id: u64) -> SpaceName {
        SpaceName {
            id,
            text: long(),
            by: NamedBy::Owner,
        }
    }

    fn path(apps: u64, people: u8) -> Path {
        let app = |id| AppName {
            id,
            text: long(),
            by: NamedBy::Itself,
        };
        let person = |key| PersonName {
            key: vec![key; 32],
            text: long(),
            by: NamedBy::Itself,
            same: false,
        };
        Path {
            from: space(1),
            to: space(2),
            through: (0..apps).map(app).collect(),
            seen_by: (0..people).map(person).collect(),
            more: 3,
        }
    }

    fn prompt(spaces: usize, paths: usize, apps: u64) -> Prompt {
        Prompt {
            number: 1,
            app: app_name(1, &long()),
            publisher: vec![1; 32],
            launch: Some(1),
            kind: PromptKind::Item {
                needs: long(),
                spaces: (0..spaces as u64).map(space).collect(),
            },
            reason: Some(long()),
            paths: vec![path(apps, 30); paths],
            more: 0,
            may_miss_paths: false,
        }
    }

    #[test]
    fn long_names_are_cut_and_say_so() {
        for (text, max, expected) in [
            ("", 4, ""),
            ("äöüß", 4, "äöüß"),
            ("äöüß!", 4, "äöü…"),
            ("ab", 1, "…"),
        ] {
            let mut name = text.to_owned();
            cut(&mut name, max);
            assert_eq!(name, expected);
        }
        let name = space_name(&"x".repeat(100), 0x1234_5678_9abc_def0);
        assert_eq!(name.text.chars().count(), MAX_NAME);
        assert!(name.text.ends_with("x… 12345678"), "{}", name.text);
        assert_eq!(person_name(&PersonKey([0xab; 32])).text, "abababab");
    }

    #[test]
    fn names_that_look_the_same_say_so() {
        fn name(text: &str) -> Option<Name> {
            Name::new(text).ok()
        }
        let key = |n| PersonKey([n; 32]);
        let space = |text, people: &[(u8, Option<&str>)]| SpaceNames {
            name: text,
            people: (people.iter())
                .map(|&(n, text)| (key(n), text.and_then(name)))
                .collect(),
        };
        let db = [7; 32];
        let people = [
            (1, Some("Ana")),
            (2, Some("Eva")),
            (3, Some("eva")),
            (4, None),
            (5, Some("Bob")),
        ];
        let mut names = Names {
            databases: BTreeMap::from([(db, "tasks".into())]),
            spaces: BTreeMap::from([
                ((db, 1 << 32), space(name("Kitchen"), &people)),
                ((db, 2 << 32), space(None, &[(2, Some("Eva"))])),
                ((db, 3 << 32), space(name("Garden"), &[])),
                (([8; 32], 4 << 32), space(name("garden"), &[])),
            ]),
            ..Names::default()
        };
        let shown = |names: &Names, id: u64| {
            let space = names.space((db, id << 32));
            (space.text, space.by)
        };
        assert_eq!(shown(&names, 1), ("Kitchen".into(), NamedBy::Owner));
        assert_eq!(shown(&names, 2), ("tasks 00000002".into(), NamedBy::Itself));
        let garden = "Garden 00000003".to_string();
        assert_eq!(shown(&names, 3), (garden, NamedBy::Owner));

        let people = |names: &Names, id: u64| -> Vec<_> {
            let all = names.members((db, id << 32)).into_iter();
            all.map(|one| (one.text, one.by == NamedBy::User, one.same))
                .collect()
        };
        let own = |text: &str| (text.to_string(), false, false);
        let twice = |text: &str| (text.to_string(), false, true);
        let all = [own("Ana"), twice("Eva"), twice("eva"), own("04040404")];
        assert_eq!(people(&names, 1)[..4], all);
        assert_eq!(people(&names, 2), [own("Eva")]);
        // Bob calls himself like somebody whom the user has named.
        names.people.insert(key(1), "Bob".into());
        names.people.insert(key(3), "Eva's sister".into());
        let given = |text: &str, same| (text.to_string(), true, same);
        let all = [
            given("Bob", true),
            own("Eva"),
            given("Eva's sister", false),
            own("04040404"),
            twice("Bob"),
        ];
        assert_eq!(people(&names, 1), all);
    }

    #[test]
    fn a_prompt_with_five_paths_and_long_names_fits() {
        let mut usual = prompt(3, 7, 4);
        assert!(fit(&mut usual));
        // Nothing had to become shorter than usual, and what is missing is counted.
        assert_eq!((usual.paths.len(), usual.more), (5, 2));
        let first = &usual.paths[0];
        assert_eq!((first.seen_by.len(), first.more), (10, 23));
        assert_eq!(first.seen_by[0].text.chars().count(), MAX_NAME);
        assert_eq!(usual.reason.unwrap().chars().count(), MAX_REASON);
    }

    #[test]
    fn whatever_fits_can_also_be_sent() {
        for (spaces, paths, apps) in [
            (0, 5, 200),
            (100, 5, 4),
            (MAX_GRANT_SPACES, 0, 0),
            (MAX_GRANT_SPACES, 5, 60),
        ] {
            let mut prompt = prompt(spaces, paths, apps);
            assert!(fit(&mut prompt), "{spaces} spaces, {paths} paths");
            assert_eq!(prompt.paths.len() + prompt.more as usize, paths);
            let PromptKind::Item { spaces: left, .. } = &prompt.kind else {
                panic!("another prompt")
            };
            // The user can only choose what is there, so no space is ever left out.
            assert_eq!(left.len(), spaces);
            let reply = Reply::Prompt(ShellPromptReply::Open { prompt });
            assert!(reply.encode(VERSION).is_ok());
        }
        assert!(!fit(&mut prompt(3_000, 0, 0)));
    }

    #[test]
    fn a_grant_for_many_spaces_fits() {
        let mut grant = GrantInfo {
            id: 1,
            app: 1,
            needs: "x".repeat(100_000),
            spaces: Some((0..MAX_GRANT_SPACES as u64).map(space).collect()),
        };
        assert!(fit(&mut grant));
        assert_eq!(grant.spaces.unwrap().len(), MAX_GRANT_SPACES);
        assert_eq!(grant.needs.chars().count(), MAX_NEEDS);
    }
}
