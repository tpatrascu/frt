//! What the user can write on our own pages: one line of text, with a cursor.

use crate::keys::Key;
use crate::proto::Modifiers;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Field {
    text: String,
    /// The place of the cursor, in bytes.
    at: usize,
    /// What the input method shows before it is finished.
    composed: String,
    /// So many characters at most.
    most: usize,
}

/// What a key has done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    Nothing,
    Changed,
    /// The user is finished.
    Enter,
}

impl Field {
    pub fn new(text: &str, most: usize) -> Self {
        let mut field = Self {
            most,
            ..Self::default()
        };
        field.insert(text);
        field
    }

    /// Without the spaces around it.
    pub fn text(&self) -> &str {
        self.text.trim()
    }

    pub fn clear(&mut self) {
        *self = Self::new("", self.most);
    }

    /// Whatever does not fit is left out.
    pub fn insert(&mut self, text: &str) {
        self.composed.clear();
        let room = self.most.saturating_sub(self.text.chars().count());
        // A link that was copied out of a letter can have several lines.
        let new = text.chars().filter(|c| !c.is_control()).take(room);
        let new: String = new.collect();
        self.text.insert_str(self.at, &new);
        self.at += new.len();
    }

    pub fn compose(&mut self, text: &str) {
        self.composed = text.chars().filter(|c| !c.is_control()).collect();
    }

    fn before(&self) -> usize {
        let last = self.text[..self.at].chars().next_back();
        self.at - last.map_or(0, char::len_utf8)
    }

    fn after(&self) -> usize {
        let next = self.text[self.at..].chars().next();
        self.at + next.map_or(0, char::len_utf8)
    }

    pub fn press(&mut self, key: &Key, modifiers: &Modifiers) -> Pressed {
        let old = self.clone();
        match key.name.as_str() {
            "Enter" => return Pressed::Enter,
            "ArrowLeft" => self.at = self.before(),
            "ArrowRight" => self.at = self.after(),
            "Home" => self.at = 0,
            "End" => self.at = self.text.len(),
            "Backspace" if modifiers.control => {
                self.text.drain(..self.at);
                self.at = 0;
            }
            "Backspace" => {
                let from = self.before();
                self.text.drain(from..self.at);
                self.at = from;
            }
            "Delete" => {
                let end = self.after();
                self.text.drain(self.at..end);
            }
            _ if modifiers.control || modifiers.alt || modifiers.logo => {}
            _ => {
                if let Some(text) = &key.text {
                    self.insert(text);
                }
            }
        }
        match *self == old {
            true => Pressed::Nothing,
            false => Pressed::Changed,
        }
    }

    /// The part that fits into this width and has the cursor in it, and where the cursor is there.
    pub fn shown(&self, width: f64, measure: &mut dyn FnMut(&str) -> f64) -> (String, f64) {
        let before = format!("{}{}", &self.text[..self.at], self.composed);
        let mut start = 0;
        let mut cursor = measure(&before);
        while cursor > width && start < before.len() {
            // A long link does not need each step.
            let step = ((before.len() - start) / 8).max(1);
            start = before.ceil_char_boundary(start + step);
            cursor = measure(&before[start..]);
        }
        let mut shown = before[start..].to_owned();
        for letter in self.text[self.at..].chars() {
            shown.push(letter);
            if measure(&shown) > width {
                shown.pop();
                break;
            }
        }
        (shown, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::NONE;

    fn press(field: &mut Field, name: &str) -> Pressed {
        let is_letter = name.chars().count() == 1;
        let key = Key {
            name: name.into(),
            text: is_letter.then(|| name.into()),
            letter: None,
        };
        field.press(&key, &NONE)
    }

    #[test]
    fn letters_are_written_and_removed_at_the_cursor() {
        let mut field = Field::new("Zoë", 5);
        for name in ["ArrowLeft", "x", "Backspace", "ArrowLeft", "Delete", "é"] {
            assert_eq!(press(&mut field, name), Pressed::Changed, "{name}");
        }
        assert_eq!(field.text(), "Zéë");
        press(&mut field, "Home");
        assert_eq!(press(&mut field, "Backspace"), Pressed::Nothing);
        assert_eq!(press(&mut field, "ArrowLeft"), Pressed::Nothing);
        press(&mut field, "End");
        assert_eq!(press(&mut field, "Delete"), Pressed::Nothing);
        assert_eq!(press(&mut field, "F1"), Pressed::Nothing);
        assert_eq!(press(&mut field, "Enter"), Pressed::Enter);
        // No more than five.
        field.insert("12\n345");
        assert_eq!(field.text(), "Zéë12");
    }

    #[test]
    fn a_shortcut_is_no_letter() {
        let mut field = Field::new("a", 5);
        let key = Key {
            name: "c".into(),
            text: Some("c".into()),
            letter: Some('c'),
        };
        let control = Modifiers {
            control: true,
            ..NONE
        };
        assert_eq!(field.press(&key, &control), Pressed::Nothing);
    }

    #[test]
    fn the_cursor_is_always_visible() {
        let mut measure = |text: &str| text.chars().count() as f64;
        let mut field = Field::new(&"abcdefghij".repeat(40), 1_000);
        for at in ["End", "Home", "ArrowRight", "ArrowRight"] {
            press(&mut field, at);
            let (text, cursor) = field.shown(20.0, &mut measure);
            assert!(text.len() <= 20 && (0.0..=20.0).contains(&cursor), "{text}");
        }
        let (text, cursor) = field.shown(20.0, &mut measure);
        assert_eq!((&text[..3], cursor), ("abc", 2.0));
        // What is not finished is shown where it will be.
        field.compose("né");
        assert_eq!(field.shown(8.0, &mut measure), ("abnécdef".into(), 4.0));
        field.insert("nö");
        assert_eq!(field.shown(8.0, &mut measure), ("abnöcdef".into(), 4.0));
    }
}
