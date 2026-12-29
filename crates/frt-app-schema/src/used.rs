//! Which columns of the tables an SQL text uses.
//!
//! Only fdb knows for certain what a name stands for: `owner` in a subquery can be a column of the
//! table there, or of the one around it. So this renames one column after the other and asks fdb
//! again. If the text still means the same, it does not use the column.

use std::collections::{BTreeMap, BTreeSet};

use fdb_query::types::DataType;
use sqlparser::tokenizer::Token;

use crate::dml::{self, Dml};
use crate::error::Result;
use crate::params::{Translated, tokens};
use crate::query::{Source, bind, with_limit};
use crate::schema::AppSchema;

/// Tables with the columns that are used. Of a table in `count(*)`, there may be none.
pub type Used = BTreeMap<String, BTreeSet<String>>;

/// What a text means: the plans of fdb, with positions instead of names. They are only compared.
pub(crate) type Meaning = Vec<Plan>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Plan {
    Known(String),
    /// fdb has checked the names, but there is no plan, because a view cannot contain this.
    Unknown,
}

/// The columns that a query uses anywhere, also in its conditions.
///
/// `is_single` is for `query!`, which can have an `ORDER BY` without `LIMIT`.
pub fn of_query(
    schema: &AppSchema,
    sql: &str,
    params: &[DataType],
    is_single: bool,
) -> Result<Used> {
    let query = Translated::numbered(sql, params);
    let query = match is_single {
        true => with_limit(&query)?,
        false => query,
    };
    used(schema, &query, |schema| {
        let sources: Vec<_> = schema.tables().iter().map(Source::from).collect();
        let bound = bind(&query, &sources)?;
        Ok(vec![Plan::Known(format!("{bound:?}"))])
    })
}

/// What a statement changes, and the columns that it reads for that.
pub fn of_statement(schema: &AppSchema, sql: &str, params: &[DataType]) -> Result<(Dml, Used)> {
    let statement = Translated::numbered(sql, params);
    let dml = dml::check(schema, &statement)?;
    let mut used = used(schema, &statement, |schema| {
        dml::meaning(schema, &statement)
    })?;
    // Its own table is always there, because the store looks for the rows.
    used.entry(dml.table.clone()).or_default();
    Ok((dml, used))
}

fn used(
    schema: &AppSchema,
    text: &Translated,
    meaning: impl Fn(&AppSchema) -> Result<Meaning>,
) -> Result<Used> {
    let expected = meaning(schema)?;
    let named = identifiers(text)?;
    let mut new = "frt_renamed_".to_owned();
    while text.sql.contains(&new) {
        new.push('_');
    }
    // Whether the text no longer means the same, if something with this name gets another one.
    let depends = |name: &str, rename: &dyn Fn(&mut AppSchema, String)| {
        if !named.contains(name) {
            // Only `NATURAL JOIN` could use it anyway, and the macros refuse that.
            return false;
        }
        let mut renamed = schema.clone();
        rename(&mut renamed, format!("{new}{name}"));
        let Ok(found) = meaning(&renamed) else {
            return true;
        };
        let is_same = |(found, plan): (&Plan, &Plan)| match (found, plan) {
            (Plan::Known(found), Plan::Known(plan)) => found.replace(&new, "") == *plan,
            // Rather one too many than one too few.
            _ => false,
        };
        found.len() != expected.len() || !found.iter().zip(&expected).all(is_same)
    };
    let mut used = Used::new();
    for (table, def) in schema.tables().iter().enumerate() {
        if !depends(&def.name, &|schema, name| schema.tables[table].name = name) {
            continue;
        }
        let columns = def.columns.iter().enumerate().filter(|(no, column)| {
            depends(&column.name, &|schema, name| {
                schema.tables[table].columns[*no].name = name;
            })
        });
        let columns = columns.map(|(_, column)| column.name.clone()).collect();
        used.insert(def.name.clone(), columns);
    }
    Ok(used)
}

/// All names in the text, whatever they stand for.
fn identifiers(text: &Translated) -> Result<BTreeSet<String>> {
    let words = tokens(&text.sql)?.into_iter().filter_map(|token| {
        let Token::Word(word) = token.token else {
            return None;
        };
        Some(match word.quote_style {
            Some(_) => word.value,
            None => word.value.to_ascii_lowercase(),
        })
    });
    Ok(words.collect())
}

#[cfg(test)]
#[path = "used_tests.rs"]
mod tests;
