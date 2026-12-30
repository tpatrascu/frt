//! Names in the words of the UI service, and how they fit into one message.
//!
//! Until [Y4](../../../plans/sync_y4_plan.md) brings names for people and spaces, a short form of their
//! number stands for them.

use std::collections::BTreeMap;

use frt_ipc::wire::EncodeError;
use frt_ipc::{Encoder, MAX_PAYLOAD_BYTES};
use frt_package::format_hex_32;
use frt_sync::crypto::PersonKey;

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

/// Of a space in this database.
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
    }
}

/// What the user calls the apps and databases.
#[derive(Debug, Default)]
pub struct Names {
    pub apps: BTreeMap<AppId, String>,
    pub databases: BTreeMap<DatabaseId, String>,
}

impl Names {
    fn space(&self, (database, number): SpaceKey) -> SpaceName {
        let name = self.databases.get(&database);
        space_name(name.map_or("?", String::as_str), number)
    }

    /// In the words of the UI service.
    pub fn path(&self, way: &Way<'_>) -> Path {
        let app = |id: &AppId| app_name(*id, self.apps.get(id).map_or("?", String::as_str));
        let shown = way.seen_by.iter().take(MAX_PEOPLE);
        Path {
            from: self.space(way.from),
            to: self.space(way.to),
            through: way.through.iter().map(app).collect(),
            seen_by: shown.map(person_name).collect(),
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
