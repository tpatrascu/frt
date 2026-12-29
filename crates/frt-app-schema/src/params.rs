//! Parameters with names, such as `$text` and `$list.space`, become `$1`, `$2` and so on.

use std::fmt;

use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::DataType;
use sqlparser::tokenizer::{Location, Span, Token, TokenWithSpan, Tokenizer, Whitespace};

use crate::error::{Error, Result};
use crate::sql::DIALECT;

/// A parameter of a query, as its developer declares it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub ty: ParamType,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamType {
    /// `$text`
    Value(DataType),
    /// `$list.space` and `$list.id`, for example the [key of a table](crate::TableDef::key_type).
    Fields(Vec<(String, DataType)>),
}

impl Param {
    pub fn new(name: impl Into<String>, ty: ParamType) -> Self {
        let name = name.into();
        Self { name, ty }
    }
}

/// What the value of `$1` or a later number is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Positional {
    /// Name of the parameter. For a `?`, its position from 1.
    pub param: String,
    pub field: Option<String>,
    pub data_type: DataType,
}

impl fmt::Display for Positional {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "${}", self.param)?;
        self.field
            .iter()
            .try_for_each(|field| write!(f, ".{field}"))
    }
}

/// SQL with numbers in the places of the names. Numbers are given in the order of the text, and the
/// same name always gets the same number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translated {
    pub sql: String,
    /// `$1`, `$2` and so on. All of them occur in the text.
    pub params: Vec<Positional>,
    replaced: Vec<Replaced>,
}

/// A place that has another length than in the text of the developer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Replaced {
    line: u64,
    /// The first column after it, in both texts.
    end: u64,
    original_end: u64,
}

impl Translated {
    /// Translate the named parameters of a query or statement. Texts in quotes and comments stay as
    /// they are. Every declared parameter must be used, but not every field of it.
    pub fn new(sql: &str, declared: &[Param]) -> Result<Self> {
        for (no, param) in declared.iter().enumerate() {
            let name = &param.name;
            if declared[..no].iter().any(|other| other.name == *name) {
                return Err(Error::new(format!("the parameter ${name} is there twice")));
            }
        }
        let result = Self::with_some_of(sql, declared)?;
        let used = |param: &Param| result.params.iter().any(|used| used.param == param.name);
        match declared.iter().find(|param| !used(param)) {
            Some(Param { name, .. }) => {
                Err(Error::new(format!("the parameter ${name} is not used")))
            }
            None => Ok(result),
        }
    }

    /// The SQL for the program: without comments, and without empty space around it. So a comment in
    /// the source changes neither the program nor the `queries.sql` of its package, and cannot be
    /// taken for one of the lines between the queries there.
    pub fn text(&self) -> String {
        let mut writer = Writer::new(&self.sql);
        // Whatever cannot be read has been refused before.
        for token in tokens(&self.sql).unwrap_or_default() {
            let is_comment = matches!(
                token.token,
                Token::Whitespace(
                    Whitespace::SingleLineComment { .. } | Whitespace::MultiLineComment(_)
                )
            );
            if !is_comment {
                continue;
            }
            writer.copy_until(token.span.start);
            // It could be all that is between two words.
            writer.result.sql.push(' ');
            let rest = writer.split_at(token.span.end).1;
            (writer.rest, writer.at) = (rest, token.span.end);
        }
        writer.finish().sql.trim().to_owned()
    }

    /// SQL that already has `$1`, `$2` and so on, as it is in a program.
    pub fn numbered(sql: &str, types: &[DataType]) -> Self {
        let params = types.iter().zip(1..).map(|(&data_type, no)| Positional {
            param: i32::to_string(&no),
            field: None,
            data_type,
        });
        Self {
            sql: sql.into(),
            params: params.collect(),
            replaced: Vec::new(),
        }
    }

    /// The same if some of the parameters can be missing in the text, as in a command, which can use
    /// them for something else.
    pub fn with_some_of(sql: &str, declared: &[Param]) -> Result<Self> {
        let mut writer = Writer::new(sql);
        let tokens = tokens(sql)?;
        for (no, token) in tokens.iter().enumerate() {
            let Token::Placeholder(written) = &token.token else {
                if let Some(&at) = question_marks(token).first() {
                    let text = "a parameter needs a name, such as $name, instead of ?";
                    return Err(Error::at(Span::new(at, at), text));
                }
                continue;
            };
            let name = written.trim_start_matches('$');
            let field = field_after(&tokens[no + 1..]);
            let end = field.map_or(token.span.end, |(_, end)| end);
            let field = field.map(|(field, _)| field);
            let param = find(declared, name, field).map_err(|text| Error::at(token.span, text))?;
            writer.replace(token.span.start, end, param);
        }
        Ok(writer.finish())
    }

    /// Translate a statement with a `?` for each value, as in
    /// `tx.sql("INSERT INTO history (task, who) VALUES (?, ?)", (task, me))`.
    pub fn from_question_marks(sql: &str, types: &[DataType]) -> Result<Self> {
        let mut writer = Writer::new(sql);
        let mut count = 0;
        for token in &tokens(sql)? {
            if let Token::Placeholder(name) = &token.token {
                let text = format!("use either names, such as {name}, or ? for all parameters");
                return Err(Error::at(token.span, text));
            }
            for start in question_marks(token) {
                let data_type = types.get(count).copied().unwrap_or(DataType::Bool);
                count += 1;
                let end = Location::new(start.line, start.column + 1);
                let param = Positional {
                    param: count.to_string(),
                    field: None,
                    data_type,
                };
                writer.replace(start, end, param);
            }
        }
        if count != types.len() {
            return Err(Error::new(format!(
                "it has {count} parameters (?), but there are {} values",
                types.len()
            )));
        }
        Ok(writer.finish())
    }

    /// The types of `$1`, `$2` and so on.
    pub fn types(&self) -> Vec<DataType> {
        self.params.iter().map(|param| param.data_type).collect()
    }

    /// Check all names and types of a query over these tables. It fails for whatever a view cannot
    /// contain, such as `ORDER BY` without `LIMIT`.
    pub fn bind(&self, tables: &[LocalTable]) -> fdb_query::error::Result<LocalQuery> {
        LocalQuery::new(tables, &self.types(), &self.sql, None)
    }

    /// Another text with the same parameters and some more. Positions in it say nothing about the text
    /// of the developer.
    pub(crate) fn rewritten(
        &self,
        sql: String,
        more: impl IntoIterator<Item = Positional>,
    ) -> Self {
        Self {
            sql,
            params: self.params.iter().cloned().chain(more).collect(),
            replaced: Vec::new(),
        }
    }

    /// An error with a position in [`Self::sql`] gets the one in the text of the developer.
    pub(crate) fn original(&self, err: Error) -> Error {
        let at = err.at.map(|(line, column)| {
            let before = self.replaced.iter().rev();
            let mut before = before.filter(|place| place.line == line && place.end <= column);
            let column = before
                .next()
                .map_or(column, |place| column - place.end + place.original_end);
            (line, column)
        });
        Error { at, ..err }
    }
}

/// Keep the declared types of positional parameters even when fdb binds an untyped null.
/// Only surround placeholder tokens, preserving their numbers and the original SQL spelling.
pub fn typed_sql(sql: &str, types: &[DataType]) -> Result<String> {
    let mut writer = Writer::new(sql);
    for token in tokens(sql)? {
        let Token::Placeholder(name) = token.token else {
            continue;
        };
        let ty = name
            .strip_prefix('$')
            .and_then(|n| n.parse::<usize>().ok())
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| types.get(i))
            .ok_or_else(|| Error::at(token.span, format!("no type for {name}")))?;
        writer.copy_until(token.span.start);
        writer.result.sql.push_str("CAST(");
        writer.copy_until(token.span.end);
        writer.result.sql.push_str(" AS ");
        writer.result.sql.push_str(ty.name());
        writer.result.sql.push(')');
    }
    Ok(writer.finish().sql)
}

pub(crate) fn tokens(sql: &str) -> Result<Vec<TokenWithSpan>> {
    Ok(Tokenizer::new(&DIALECT, sql).tokenize_with_location()?)
}

/// Where a token has a `?` that is not in a text, a quoted name or a comment. `||?` is a single token,
/// because it could be an operator.
fn question_marks(token: &TokenWithSpan) -> Vec<Location> {
    let printed = token.to_string();
    let is_comment = matches!(token.token, Token::Whitespace(_));
    let is_text = matches!(token.token, Token::DollarQuotedString(_));
    if is_comment || is_text || printed.contains(['\'', '"']) {
        return Vec::new();
    }
    let start = token.span.start;
    (start.column..)
        .zip(printed.chars())
        .filter(|(_, char)| *char == '?')
        .map(|(column, _)| Location::new(start.line, column))
        .collect()
}

/// The field in `$list.space`, if these tokens come after `$list`, and where it ends.
fn field_after(tokens: &[TokenWithSpan]) -> Option<(&str, Location)> {
    match tokens {
        [dot, field, ..] if dot.token == Token::Period => match &field.token {
            Token::Word(word) if word.quote_style.is_none() => {
                Some((word.value.as_str(), field.span.end))
            }
            _ => None,
        },
        _ => None,
    }
}

fn find(
    declared: &[Param],
    name: &str,
    field: Option<&str>,
) -> std::result::Result<Positional, String> {
    let Some(param) = declared.iter().find(|param| param.name == name) else {
        let known: Vec<_> = declared
            .iter()
            .map(|param| format!("${}", param.name))
            .collect();
        return Err(match &known[..] {
            [] => format!("there is no parameter ${name}, because none is declared"),
            known => format!("there is no parameter ${name}, only {}", known.join(", ")),
        });
    };
    let data_type = match (&param.ty, field) {
        (ParamType::Value(ty), None) => *ty,
        (ParamType::Value(ty), Some(field)) => {
            let ty = ty.name();
            return Err(format!("${name} is a {ty} and has no field '{field}'"));
        }
        (ParamType::Fields(fields), field) => {
            let found = fields.iter().find(|(name, _)| Some(name.as_str()) == field);
            let known: Vec<_> = fields
                .iter()
                .map(|(field, _)| format!("${name}.{field}"))
                .collect();
            let known = known.join(", ");
            match (found, field) {
                (Some((_, ty)), _) => *ty,
                (None, Some(field)) => {
                    return Err(format!("${name} has no field '{field}', only {known}"));
                }
                (None, None) => {
                    return Err(format!("${name} has several values. Use one of {known}"));
                }
            }
        }
    };
    if data_type.is_list() {
        return Err(format!("${name} is an array, which is not supported"));
    }
    Ok(Positional {
        param: name.into(),
        field: field.map(Into::into),
        data_type,
    })
}

/// Copies a text and replaces places in it, from the beginning to the end.
struct Writer<'a> {
    rest: &'a str,
    /// Where the rest begins.
    at: Location,
    /// The column at the end of the new text.
    column: u64,
    result: Translated,
}

impl<'a> Writer<'a> {
    fn new(sql: &'a str) -> Self {
        Self {
            rest: sql,
            at: Location::new(1, 1),
            column: 1,
            result: Translated {
                sql: String::new(),
                params: Vec::new(),
                replaced: Vec::new(),
            },
        }
    }

    /// The text up to a place, and the rest. Counts like the tokenizer.
    fn split_at(&self, to: Location) -> (&'a str, &'a str) {
        let mut at = self.at;
        let end = self.rest.char_indices().find_map(|(position, char)| {
            if at >= to {
                return Some(position);
            }
            at = match char {
                '\n' => Location::new(at.line + 1, 1),
                _ => Location::new(at.line, at.column + 1),
            };
            None
        });
        self.rest.split_at(end.unwrap_or(self.rest.len()))
    }

    fn copy_until(&mut self, to: Location) {
        let (before, rest) = self.split_at(to);
        self.result.sql.push_str(before);
        self.column = match before.rsplit_once('\n') {
            Some((_, line)) => 1 + line.chars().count() as u64,
            None => self.column + before.chars().count() as u64,
        };
        (self.rest, self.at) = (rest, to);
    }

    fn replace(&mut self, start: Location, end: Location, param: Positional) {
        self.copy_until(start);
        let params = &mut self.result.params;
        let no = params.iter().position(|other| *other == param);
        let no = no.unwrap_or_else(|| {
            params.push(param);
            params.len() - 1
        });
        let number = format!("${}", no + 1);
        self.column += number.len() as u64;
        self.result.sql.push_str(&number);
        self.result.replaced.push(Replaced {
            line: end.line,
            end: self.column,
            original_end: end.column,
        });
        (self.rest, self.at) = (self.split_at(end).1, end);
    }

    fn finish(mut self) -> Translated {
        self.result.sql.push_str(self.rest);
        self.result
    }
}

#[cfg(test)]
#[path = "params_tests.rs"]
mod tests;
