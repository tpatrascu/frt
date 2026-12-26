//! Names in Rust for tables and columns.

use proc_macro2::Span;
use syn::Ident;
use syn::ext::IdentExt;

/// What `schema!` calls the types and functions for a table.
pub struct TableNames {
    /// `tasks()`, the same as the table.
    pub function: Ident,
    /// `TasksAccess`, with the functions `get`, `insert` and so on.
    pub access: Ident,
    /// `TaskId`, the primary key.
    pub key: Ident,
    /// `NewTask`
    pub new: Ident,
    /// `SavedTask`
    pub saved: Ident,
    /// `TaskChange`
    pub change: Ident,
    /// `TaskCounters`
    pub counters: Ident,
}

impl TableNames {
    pub fn new(table: &str, span: Span) -> Option<Self> {
        let one = pascal(&singular(table));
        let name = |name: String| ident(&name, span);
        Some(Self {
            function: ident(table, span)?,
            access: name(format!("{}Access", pascal(table)))?,
            key: name(key_name(table))?,
            new: name(format!("New{one}"))?,
            saved: name(format!("Saved{one}"))?,
            change: name(format!("{one}Change"))?,
            counters: name(format!("{one}Counters"))?,
        })
    }

    pub fn types(&self) -> [&Ident; 6] {
        [
            &self.access,
            &self.key,
            &self.new,
            &self.saved,
            &self.change,
            &self.counters,
        ]
    }
}

/// The type of the primary key: `TaskId` for `tasks`.
pub fn key_name(table: &str) -> String {
    format!("{}Id", pascal(&singular(table)))
}

/// `tasks` becomes `task`. Only the usual endings, so that the result can be guessed.
fn singular(table: &str) -> String {
    let lower = table.to_ascii_lowercase();
    let cut = |bytes: usize| table[..table.len() - bytes].to_owned();
    let ends = |ending: &str| lower.ends_with(ending);
    if ends("ies") && lower.len() > 4 {
        cut(3) + "y"
    } else if ends("sses") || ends("xes") || ends("ches") || ends("shes") {
        cut(2)
    } else if ends("s") && !ends("ss") && !ends("us") && !ends("is") && lower.len() > 1 {
        cut(1)
    } else {
        table.to_owned()
    }
}

/// `task_lists` becomes `TaskLists`.
fn pascal(name: &str) -> String {
    let words = name.split('_').filter(|word| !word.is_empty());
    let word = |word: &str| {
        let mut chars = word.chars();
        let first = chars.next().into_iter().flat_map(char::to_uppercase);
        first.chain(chars).collect::<String>()
    };
    words.map(word).collect()
}

/// The type for the data of a command: `CompleteTask` for `complete_task`.
pub fn command_name(function: &str, span: Span) -> Option<Ident> {
    ident(&pascal(function), span)
}

/// `None` if Rust cannot have such a name. Keywords get `r#`.
pub fn ident(name: &str, span: Span) -> Option<Ident> {
    if name.contains('#') {
        return None;
    }
    if let Ok(ident) = syn::parse_str::<Ident>(name) {
        return Some(Ident::new(&ident.to_string(), span));
    }
    if ["self", "Self", "super", "crate", "_"].contains(&name) {
        return None;
    }
    let raw = syn::parse_str::<Ident>(&format!("r#{name}")).ok()?;
    Some(Ident::new_raw(&raw.unraw().to_string(), span))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_tables_can_be_guessed() {
        let cases = [
            ("tasks", "TaskId"),
            ("task_lists", "TaskListId"),
            ("history", "HistoryId"),
            ("categories", "CategoryId"),
            ("boxes", "BoxId"),
            ("addresses", "AddressId"),
            ("notes", "NoteId"),
            ("status", "StatusId"),
            ("analysis", "AnalysisId"),
            ("ties", "TieId"),
            ("Windows", "WindowId"),
            ("s", "SId"),
        ];
        for (table, expected) in cases {
            assert_eq!(key_name(table), expected);
        }
    }

    #[test]
    fn only_possible_names_are_used() {
        let name = |name| ident(name, Span::call_site()).map(|ident| ident.to_string());
        assert_eq!(name("title").as_deref(), Some("title"));
        assert_eq!(name("type").as_deref(), Some("r#type"));
        for wrong in [
            "", "self", "crate", "_", "a b", "1", "?column?", "a.b", "r#a",
        ] {
            assert_eq!(name(wrong), None, "{wrong}");
        }
    }
}
