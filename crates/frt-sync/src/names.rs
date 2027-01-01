//! What people and spaces are called.
//!
//! A person chooses their own name, and signs it as a [`PersonCard`]. Any member can pass it on. The
//! name of a space is a decision of an owner, see
//! [`GovOp::SetSpaceName`](crate::governance::GovOp::SetSpaceName). Both are only claims: two people can
//! have the same name, and only the key says who somebody is.

use std::fmt;

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{CryptoError, DOMAIN_PERSON_CARD, PersonKey, PersonSecret, Signature};

/// The most characters of a name.
pub const MAX_NAME_CHARS: usize = 64;
/// The same in bytes.
pub const MAX_NAME_BYTES: usize = 4 * MAX_NAME_CHARS;

/// A name that can be shown to others in the middle of a sentence. Others do not exist as a value.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(String);

/// Why a text cannot be a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAName {
    Empty,
    TooLong,
    /// It begins or ends with a space.
    SpaceAtEnd,
    /// A control character, the end of a line, or something that nobody can see and that could
    /// change how the text around it looks.
    Forbidden(char),
}

impl fmt::Display for NotAName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("a name cannot be empty"),
            Self::TooLong => write!(f, "a name has at most {MAX_NAME_CHARS} characters"),
            Self::SpaceAtEnd => f.write_str("a name cannot begin or end with a space"),
            Self::Forbidden(one) => write!(f, "a name cannot contain {}", one.escape_unicode()),
        }
    }
}

impl std::error::Error for NotAName {}

/// Whether a character does something to the text around it instead of being part of it.
fn is_forbidden(one: char) -> bool {
    one.is_control()
        || matches!(one,
            // They change the direction of writing, also of what follows the name.
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{206f}'
            // The end of a line or of a paragraph.
            | '\u{2028}' | '\u{2029}'
            // Nobody sees them, so two names would look the same. The one that joins letters
            // (U+200D) and the one that separates them (U+200C) belong to some languages and emoji.
            | '\u{ad}' | '\u{180e}' | '\u{200b}' | '\u{2060}'..='\u{2065}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

impl Name {
    pub fn new(text: &str) -> Result<Self, NotAName> {
        if text.trim().is_empty() {
            return Err(NotAName::Empty);
        }
        if text.chars().nth(MAX_NAME_CHARS).is_some() {
            return Err(NotAName::TooLong);
        }
        if text.trim() != text {
            return Err(NotAName::SpaceAtEnd);
        }
        match text.chars().find(|one| is_forbidden(*one)) {
            Some(one) => Err(NotAName::Forbidden(one)),
            None if text
                .chars()
                .all(|one| matches!(one, '\u{200c}' | '\u{200d}')) =>
            {
                Err(NotAName::Empty)
            }
            None => Ok(Self(text.to_owned())),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub(crate) fn write_to(&self, out: &mut Writer) {
        out.text(&self.0);
    }

    pub(crate) fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let text = input.text()?;
        if text.len() > MAX_NAME_BYTES {
            return Err(Malformed::TooLarge);
        }
        Self::new(text).map_err(|_| Malformed::WrongName)
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// The name that a person has chosen, the same in all spaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonCard {
    pub person: PersonKey,
    pub name: Name,
    /// The card with the highest number counts.
    pub number: u64,
    pub sig: Signature,
}

impl PersonCard {
    /// The fewest bytes of an encoded card.
    pub(crate) const MIN_LEN: usize = 4 + 32 + 4 + 8 + 64;

    fn signable_bytes(person: PersonKey, name: &Name, number: u64) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        out.bytes(&person.0);
        out.long(number);
        name.write_to(&mut out);
        out.0
    }

    pub fn sign(person: &PersonSecret, name: Name, number: u64) -> Self {
        let body = Self::signable_bytes(person.public(), &name, number);
        Self {
            person: person.public(),
            name,
            number,
            sig: person.sign(DOMAIN_PERSON_CARD, &body),
        }
    }

    pub fn verify(&self) -> Result<(), CryptoError> {
        let body = Self::signable_bytes(self.person, &self.name, self.number);
        self.person.verify(DOMAIN_PERSON_CARD, &body, &self.sig)
    }

    /// Whether this one counts instead of the one that is known. With the same number, the one that was
    /// there first stays. Otherwise, two of them could replace each other forever.
    pub fn replaces(&self, known: Option<&Self>) -> bool {
        known.is_none_or(|known| known.number < self.number)
    }

    pub fn write_to(&self, out: &mut Writer) {
        let mut card = Writer(Vec::new());
        card.bytes(&self.person.0);
        self.name.write_to(&mut card);
        card.long(self.number);
        card.bytes(&self.sig.0);
        out.blob(&card.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut card = input.record()?;
        let person = PersonKey(card.array()?);
        let name = Name::read_from(&mut card)?;
        let number = card.long()?;
        if number == 0 || number == u64::MAX {
            return Err(Malformed::WrongNumber(number));
        }
        let sig = Signature(card.array()?);
        card.end()?;
        Ok(Self {
            person,
            name,
            number,
            sig,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let card = Self::read_from(&mut input)?;
        input.end()?;
        Ok(card)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::assert_strictly_canonical;

    #[test]
    fn names_that_could_deceive_do_not_exist() {
        let long = "ä".repeat(MAX_NAME_CHARS);
        for name in ["Ana", "Ana María", "עדי", "محمد", "👩‍👧", "می‌خواهم", &long]
        {
            assert_eq!(Name::new(name).unwrap().as_str(), name);
        }
        let refused = |text: &str| Name::new(text).unwrap_err();
        assert_eq!(refused(""), NotAName::Empty);
        assert_eq!(refused(" \t"), NotAName::Empty);
        assert_eq!(refused("\u{200d}"), NotAName::Empty);
        assert_eq!(refused(&format!("{long}x")), NotAName::TooLong);
        assert_eq!(refused(" Ana"), NotAName::SpaceAtEnd);
        assert_eq!(refused("Ana\u{a0}"), NotAName::SpaceAtEnd);
        for one in
            "\0\n\u{7f}\u{85}\u{200b}\u{200e}\u{202e}\u{2028}\u{2067}\u{feff}\u{e0041}".chars()
        {
            assert_eq!(refused(&format!("A{one}a")), NotAName::Forbidden(one));
        }
    }

    #[test]
    fn a_card_belongs_to_its_person() {
        let ana = PersonSecret::from_seed([1; 32]);
        let bob = PersonSecret::from_seed([2; 32]);
        let card = PersonCard::sign(&ana, Name::new("Ana").unwrap(), 5);
        assert_eq!(card.verify(), Ok(()));
        assert_strictly_canonical(&card, PersonCard::encode, PersonCard::decode);

        let other = |change: fn(&mut PersonCard)| {
            let mut card = card.clone();
            change(&mut card);
            card.verify().is_err()
        };
        assert!(other(|card| card.name = Name::new("Anna").unwrap()));
        assert!(other(|card| card.number += 1));
        let stolen = PersonCard {
            person: bob.public(),
            ..card.clone()
        };
        assert!(stolen.verify().is_err());

        let newer = PersonCard::sign(&ana, Name::new("Anna").unwrap(), 6);
        assert!(newer.replaces(Some(&card)) && card.replaces(None));
        assert!(!card.replaces(Some(&newer)) && !card.replaces(Some(&card)));
    }
}
