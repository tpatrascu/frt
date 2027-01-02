//! Sentences about spaces, people and computers.
//!
//! Pure: what the broker says goes in, and texts come out.

use crate::chrome::clean_text;
use crate::prompt::{person_name, space_name};
use crate::shell_proto::{Contact, KeptIn, KeptWhy, MemberInfo, Role, SpaceInfo, SpaceWay};

/// One, or so many.
pub fn count(count: u64, one: &str, many: &str) -> String {
    match count {
        1 => format!("1 {one}"),
        count => format!("{count} {many}"),
    }
}

pub fn role_text(role: &Role) -> &'static str {
    match role {
        Role::Reader => "can read",
        Role::Writer => "can read and write",
        Role::Owner => "is an owner",
    }
}

/// The date and the time where the user is: year, month, day, hour and minute.
fn local(ms: u64) -> Option<[i32; 5]> {
    let secs = libc::time_t::try_from(ms / 1_000).ok()?;
    // SAFETY: all fields are numbers or a pointer that is never read, for which 0 is allowed.
    let mut at: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid, and it keeps none of them.
    let done = unsafe { libc::localtime_r(&secs, &mut at) };
    let all = [
        at.tm_year + 1900,
        at.tm_mon + 1,
        at.tm_mday,
        at.tm_hour,
        at.tm_min,
    ];
    (!done.is_null()).then_some(all)
}

/// Only the time if it is the same day.
pub fn time_text(ms: u64, now_ms: u64) -> String {
    let (Some(at), Some(now)) = (local(ms), local(now_ms)) else {
        return "some time ago".into();
    };
    let [year, month, day, hour, minute] = at;
    if at[..3] == now[..3] {
        format!("at {hour:02}:{minute:02}")
    } else {
        format!("on {year}-{month:02}-{day:02} at {hour:02}:{minute:02}")
    }
}

fn contact_text(contact: &Contact, now_ms: u64) -> String {
    let who = match contact.is_me {
        true => "Another computer of yours".into(),
        false => person_name(&contact.who),
    };
    match contact.at_ms {
        _ if contact.is_connected => format!("{who} is connected."),
        Some(at) => format!("{who} was seen last {}.", time_text(at, now_ms)),
        None => format!("{who} was not seen yet."),
    }
}

/// Something has gone wrong, and the user has not read it yet.
pub fn is_bad(space: &SpaceInfo) -> bool {
    let status = space.status.as_ref();
    let is_bad = status.is_some_and(|it| it.refused > 0 || it.stopped.is_some());
    is_bad || space.way == SpaceWay::Removed
}

/// The most important thing about a space in a few words.
pub fn short(space: &SpaceInfo) -> String {
    match &space.way {
        SpaceWay::Here => {}
        SpaceWay::Removed => return "you were removed".into(),
        SpaceWay::Asking => return "waiting".into(),
        SpaceWay::WaitingForHome => return "waiting for the home".into(),
        SpaceWay::Copying { done, total } => {
            return format!("{} % is here", percent(*done, *total));
        }
        SpaceWay::Refused => return "refused".into(),
        SpaceWay::Leaving => return "leaving".into(),
        SpaceWay::NeedsApp { .. } => return "needs its app".into(),
    }
    match &space.status {
        Some(status) if status.stopped.is_some() => "has stopped".into(),
        Some(status) if status.refused > 0 => format!("{} refused", status.refused),
        Some(status) if status.waiting > 0 => format!("{} only here", status.waiting),
        _ => count(space.members.into(), "member", "members"),
    }
}

/// Everything there is to say, one sentence after the other.
pub fn long(space: &SpaceInfo, now_ms: u64) -> Vec<String> {
    let mut all = Vec::new();
    if space.way == SpaceWay::Removed {
        all.push(
            "You were removed from this space. Everything of it was deleted here, also changes that \
             nobody else had yet."
                .into(),
        );
        return all;
    }
    let members = count(space.members.into(), "member", "members");
    all.push(match &space.role {
        Some(Role::Owner) => format!("{members}. You are an owner."),
        Some(Role::Writer) => format!("{members}. You can read and write."),
        Some(Role::Reader) => format!("{members}. You can read."),
        None => format!("{members}."),
    });
    match (&space.home, space.is_home) {
        (_, true) => all.push("This computer decides the order of all changes.".into()),
        (Some(home), false) => all.push(format!(
            "A computer of {} decides the order of all changes.",
            person_name(home)
        )),
        (None, false) => {}
    }
    let Some(status) = &space.status else {
        all.push("Nothing is known about the others yet.".into());
        return all;
    };
    if let Some(why) = &status.stopped {
        all.push(format!(
            "Nothing from others arrives here anymore: {}",
            clean_text(why)
        ));
    }
    if status.refused > 0 {
        let changes = count(
            status.refused.into(),
            "change of yours was",
            "changes of yours were",
        );
        all.push(format!(
            "{changes} refused, and nobody else gets to see it."
        ));
    }
    all.push(match status.waiting {
        _ if status.is_alone => {
            "Nobody else has this space yet, so everything in it is only on this computer.".into()
        }
        0 => "Everything of yours has arrived.".into(),
        1 => "1 change is only on this computer.".into(),
        waiting => format!("{waiting} changes are only on this computer."),
    });
    all.extend(status.contact.as_ref().map(|it| contact_text(it, now_ms)));
    all
}

pub fn percent(done: u64, total: u64) -> u8 {
    let share = u128::from(done) * 100 / u128::from(total.max(1));
    share.min(100) as u8
}

/// How far a space is that is not here yet.
pub fn way_text(space: &SpaceInfo) -> Option<String> {
    let whose = match &space.home {
        Some(home) => format!("the computer of {}", person_name(home)),
        None => "the other computer".into(),
    };
    Some(match &space.way {
        SpaceWay::Here | SpaceWay::Removed => return None,
        SpaceWay::Asking => format!("It waits for {whose}, which has to be on."),
        SpaceWay::WaitingForHome => {
            "The home of the space has to agree, and its computer has to be on.".into()
        }
        SpaceWay::Copying { .. } => "It is being copied.".into(),
        SpaceWay::Refused => {
            "It was refused. Maybe the invitation has ended, or somebody has used it.".into()
        }
        SpaceWay::Leaving => "Somebody else has to hear that you have left.".into(),
        SpaceWay::NeedsApp { app, version } => format!(
            "It needs the app {}, version {version}. It comes as soon as that is installed.",
            clean_text(app)
        ),
    })
}

pub fn member_note(member: &MemberInfo, now_ms: u64) -> String {
    let role = role_text(&member.role);
    match member.last_contact_ms {
        _ if member.is_me => format!("you, {role}"),
        _ if member.is_connected => format!("connected, {role}"),
        Some(at) => format!("seen {}, {role}", time_text(at, now_ms)),
        None => role.into(),
    }
}

/// What has come of the removal of a computer.
pub fn removed_text(spaces: u32, kept: &[KeptIn]) -> Vec<String> {
    let spaces = count(spaces.into(), "space", "spaces");
    let mut all = vec![format!("It was removed from {spaces}.")];
    all.extend(kept.iter().map(|kept| {
        let name = space_name(&kept.space);
        match kept.why {
            KeptWhy::IsHome => format!(
                "It is still in {name}, because it decides the order of all changes there, and no \
                 other computer can take that over yet."
            ),
            KeptWhy::Failed => format!(
                "It can still be in {name}, because removing it there did not work. Try it again."
            ),
            KeptWhy::NotHere => format!(
                "It can still be in {name}. This computer is not in that space yet, so it cannot \
                 remove anybody there. Try it again when it is."
            ),
        }
    }));
    all
}

/// Six digits in two groups, as people read them to each other.
pub fn digits_text(digits: &str) -> String {
    let digits: String = digits.chars().filter(char::is_ascii_digit).collect();
    let (first, rest) = digits.split_at(digits.len().min(3));
    format!("{first} {rest}").trim().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_proto::{NamedBy, PersonName, SpaceName, SpaceStatus};

    fn person(text: &str, by: NamedBy) -> PersonName {
        PersonName {
            key: vec![0xab; 32],
            text: text.into(),
            by,
            same: false,
        }
    }

    fn space(status: Option<SpaceStatus>) -> SpaceInfo {
        SpaceInfo {
            database: vec![1; 32],
            name: SpaceName {
                id: 1,
                text: "Project X".into(),
                by: NamedBy::Owner,
            },
            app: "Tasks".into(),
            apps: vec![1],
            way: SpaceWay::Here,
            role: Some(Role::Writer),
            members: 5,
            home: Some(person("Ana", NamedBy::User)),
            is_home: false,
            status,
        }
    }

    #[test]
    fn a_space_says_what_matters_most() {
        let fine = SpaceStatus {
            is_alone: false,
            waiting: 0,
            refused: 0,
            stopped: None,
            contact: Some(Contact {
                who: person("Bob", NamedBy::Itself),
                is_me: false,
                is_connected: true,
                at_ms: None,
            }),
        };
        let mut all = space(Some(fine.clone()));
        assert_eq!(short(&all), "5 members");
        assert!(!is_bad(&all));
        let text = long(&all, 0).join(" ");
        assert_eq!(
            text,
            "5 members. You can read and write. A computer of Ana decides the order of all changes. \
             Everything of yours has arrived. “Bob” is connected."
        );
        for (waiting, refused, stopped, expected, bad) in [
            (3, 0, None, "3 only here", false),
            (3, 1, None, "1 refused", true),
            (
                3,
                1,
                Some("the disk is full".to_owned()),
                "has stopped",
                true,
            ),
        ] {
            all.status = Some(SpaceStatus {
                waiting,
                refused,
                stopped,
                ..fine.clone()
            });
            assert_eq!((short(&all).as_str(), is_bad(&all)), (expected, bad));
            assert!(long(&all, 0).join(" ").contains("3 changes are only on"));
        }
        // A new space says nothing in the title, but on its page.
        all.status = Some(SpaceStatus {
            is_alone: true,
            contact: None,
            ..fine
        });
        assert_eq!((short(&all).as_str(), is_bad(&all)), ("5 members", false));
        let text = long(&all, 0).join(" ");
        assert!(text.contains("only on this computer") && !text.contains("arrived"));
        // Nobody claims that everything has arrived without knowing it.
        let text = long(&space(None), 0).join(" ");
        assert!(!text.contains("arrived"), "{text}");
        // Nothing of this space is here anymore.
        all.way = SpaceWay::Removed;
        assert_eq!(
            (short(&all).as_str(), is_bad(&all)),
            ("you were removed", true)
        );
        let text = long(&all, 0).join(" ");
        assert!(
            text.contains("was deleted here") && !text.contains("members"),
            "{text}"
        );
    }

    #[test]
    fn times_of_today_have_no_date() {
        let now = 1_798_800_000_000;
        assert!(time_text(now, now).starts_with("at "));
        let before = time_text(now - 3 * 24 * 60 * 60 * 1_000, now);
        assert!(before.starts_with("on 20"), "{before}");
    }

    #[test]
    fn a_share_is_never_more_than_everything() {
        for (done, total, expected) in [(0, 0, 0), (1, 3, 33), (3, 3, 100), (9, 3, 100)] {
            assert_eq!(percent(done, total), expected);
        }
        assert_eq!(percent(u64::MAX, u64::MAX), 100);
        assert_eq!(digits_text("123456"), "123 456");
    }
}
