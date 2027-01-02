//! The members that a store tells in several parts.

use std::collections::HashMap;

use crate::proto::MemberRecord;
use crate::spaces::MAX_LISTED;

/// How much of [`MAX_LISTED`] these take.
fn size(members: &[MemberRecord]) -> usize {
    members.iter().map(|member| 1 + member.devices.len()).sum()
}

/// The lists of one store of which more is to come.
#[derive(Default)]
pub(super) struct Lists {
    lists: HashMap<u64, Vec<MemberRecord>>,
    /// The size of all of them, and one for each list.
    size: usize,
}

impl Lists {
    /// Returns the list after its last part. What is too much is left out.
    pub fn add(
        &mut self,
        space: u64,
        members: Vec<MemberRecord>,
        first: bool,
        last: bool,
    ) -> Option<Vec<MemberRecord>> {
        let mut list = self.take(space);
        if first {
            list.clear();
        }
        let mut room = MAX_LISTED.saturating_sub(self.size + 1 + size(&list));
        for mut member in members {
            let before = list.last_mut().filter(|it| it.person == member.person);
            if room == 0 {
                break;
            }
            if let Some(before) = before {
                member.devices.truncate(room);
                room -= member.devices.len();
                before.devices.append(&mut member.devices);
            } else {
                member.devices.truncate(room - 1);
                room -= 1 + member.devices.len();
                list.push(member);
            }
        }
        if last {
            return Some(list);
        }
        if self.size < MAX_LISTED {
            self.size += 1 + size(&list);
            self.lists.insert(space, list);
        }
        None
    }

    fn take(&mut self, space: u64) -> Vec<MemberRecord> {
        let list = self.lists.remove(&space);
        self.size -= list.as_ref().map_or(0, |list| 1 + size(list));
        list.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(person: u32, devices: usize) -> MemberRecord {
        let mut key = [0; 32];
        key[..4].copy_from_slice(&person.to_le_bytes());
        MemberRecord {
            person: key,
            role: 1,
            name: None,
            devices: vec![[7; 32]; devices],
        }
    }

    #[test]
    fn parts_become_one_list() {
        let mut lists = Lists::default();
        assert!(lists.add(1, vec![member(1, 2)], true, false).is_none());
        // Another space in between.
        let other = lists.add(2, vec![member(9, 1)], true, true).unwrap();
        assert_eq!(other, [member(9, 1)]);
        // The same person goes on, and another one comes.
        let parts = vec![member(1, 3), member(2, 0)];
        assert!(lists.add(1, parts, false, false).is_none());
        let list = lists.add(1, vec![member(2, 1)], false, true).unwrap();
        assert_eq!(list, [member(1, 5), member(2, 1)]);
        // A list that begins again forgets the last one.
        assert!(lists.add(1, vec![member(1, 2)], true, false).is_none());
        let list = lists.add(1, vec![member(3, 1)], true, true).unwrap();
        assert_eq!(list, [member(3, 1)]);
        assert_eq!((lists.lists.len(), lists.size), (0, 0));
    }

    #[test]
    fn a_store_cannot_fill_the_memory_with_lists_that_never_end() {
        // Always new spaces, without members and with some.
        for members in [0, 3] {
            let mut lists = Lists::default();
            for space in 0..MAX_LISTED as u64 + 10 {
                let part = (0..members).map(|n| member(n, 1)).collect();
                lists.add(space, part, true, false);
            }
            assert!(lists.size <= MAX_LISTED + 8);
            assert!(lists.lists.len() <= MAX_LISTED);
        }
        // Always more devices of one person, and always more people.
        for same in [true, false] {
            let mut lists = Lists::default();
            for n in 0..1_000 {
                let person = if same { 1 } else { n };
                lists.add(1, vec![member(person, 1_000)], n == 0, false);
            }
            assert!(lists.size <= MAX_LISTED);
            let list = lists.add(1, vec![], false, true).unwrap();
            assert!(size(&list) <= MAX_LISTED && size(&list) > MAX_LISTED - 10);
        }
    }
}
