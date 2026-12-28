//! From the text of a `schema.sql` to its tables.

use std::collections::HashMap;

use fdb_query::local::{LocalLimits, LocalQuery, LocalView};
use fdb_query::types::{DataType, Value};
use sqlparser::ast::{
    self, BinaryLength, CharLengthUnits, CharacterLength, ColumnOption, CreateTableOptions, Expr,
    Ident, SqlOption, TableConstraint,
};

use crate::error::{Error, Result};
use crate::schema::{AppSchema, ColumnDef, SyncMode, TableDef};
use crate::sql::{check_complete, name_of, parse, single_ident, with_deep_stack};

/// The column that every key and every unique index of a shared table begins with.
const SPACE: &str = "space";
/// Names of the store and of fdb itself.
const RESERVED: [&str; 2] = ["frt_", "fdb_"];

pub(crate) fn schema(text: &str) -> Result<AppSchema> {
    with_deep_stack(|| {
        let mut types = Types::default();
        let mut tables: Vec<TableDef> = Vec::new();
        for statement in parse(text)? {
            let ast::Statement::CreateTable(create) = &statement else {
                let hint = match &statement {
                    ast::Statement::CreateIndex(_) => {
                        ". For a unique index, write UNIQUE (...) in the table"
                    }
                    _ => "",
                };
                return Err(Error::new(format!(
                    "schema.sql can only contain CREATE TABLE, not: {statement}{hint}"
                )));
            };
            let name = single_ident(&create.name)?;
            let table = table(create, name, &statement, &mut types).map_err(|err| {
                err.about(format!("table '{}'", name_of(name)))
                    .or_at(name.span)
            })?;
            if tables.iter().any(|other| other.name == table.name) {
                let text = format!("table '{}' is there twice", table.name);
                return Err(Error::at(name.span, text));
            }
            tables.push(table);
        }
        Ok(AppSchema { tables })
    })
}

/// What fdb makes of the names of types. Asking takes about 0.1 ms.
#[derive(Default)]
struct Types(HashMap<String, DataType>);

impl Types {
    fn get(&mut self, ty: &ast::DataType) -> Result<DataType> {
        let name = ty.to_string();
        if let Some(found) = self.0.get(&name) {
            return Ok(*found);
        }
        // The function for this is not meant for others, but every cast uses it.
        let query = LocalQuery::new(&[], &[], &format!("SELECT CAST(NULL AS {name})"), None)?;
        let found = query.columns()[0].data_type;
        if found.is_list() {
            let text = format!("a column of a table cannot be an array ({name})");
            return Err(Error::new(text));
        }
        self.0.insert(name, found);
        Ok(found)
    }
}

/// The value of a `DEFAULT`, as it would be stored in the column.
fn default_value(expr: &Expr, ty: &ast::DataType) -> Result<Value> {
    let query = LocalQuery::new(&[], &[], &format!("SELECT CAST({expr} AS {ty})"), None)?;
    let limits = LocalLimits::memory(1 << 20);
    let view = LocalView::create(&query, &[], limits, |_, _| Ok(()))?;
    let rows = view.rows().to_vec()?;
    match &rows[..] {
        [(row, 1)] => Ok(row[0].clone()),
        _ => Err(Error::new(format!("DEFAULT {expr} is not one value"))),
    }
}

/// The `N` of `VARCHAR(N)` and similar types.
fn max_bytes(ty: &ast::DataType) -> Result<Option<u32>> {
    let length = match ty {
        ast::DataType::Varchar(length)
        | ast::DataType::Char(length)
        | ast::DataType::Character(length)
        | ast::DataType::CharacterVarying(length)
        | ast::DataType::CharVarying(length)
        | ast::DataType::Nvarchar(length) => match length {
            Some(CharacterLength::IntegerLength {
                unit: Some(CharLengthUnits::Characters),
                ..
            }) => return Err(Error::new(format!("{ty}: the length counts bytes"))),
            Some(CharacterLength::IntegerLength { length, .. }) => Some(*length),
            Some(CharacterLength::Max) | None => None,
        },
        ast::DataType::Varbinary(length) => match length {
            Some(BinaryLength::IntegerLength { length }) => Some(*length),
            Some(BinaryLength::Max) | None => None,
        },
        ast::DataType::Binary(length)
        | ast::DataType::Blob(length)
        | ast::DataType::Bytes(length)
        | ast::DataType::String(length) => *length,
        _ => None,
    };
    let length = length.map(u32::try_from).transpose();
    length.map_err(|_| Error::new(format!("{ty}: the length is too large")))
}

fn byte_length(value: &Value) -> usize {
    match value {
        Value::VarChar(text) => text.len(),
        Value::VarBytes(bytes) => bytes.len(),
        _ => 0,
    }
}

/// One of the columns, with what its line says about indexes.
struct Column {
    def: ColumnDef,
    is_key: bool,
    is_unique: bool,
    /// The definition again, from the parts that were understood.
    text: String,
}

fn column(from: &ast::ColumnDef, types: &mut Types) -> Result<Column> {
    let ty = &from.data_type;
    let mut def = ColumnDef {
        name: name_of(&from.name),
        data_type: types.get(ty)?,
        nullable: true,
        default: None,
        max_bytes: max_bytes(ty)?,
    };
    let mut text = format!("{} {ty}", from.name);
    let (mut is_key, mut is_unique, mut not_null) = (false, false, false);
    for option in &from.options {
        if let Some(name) = &option.name {
            text += &format!(" CONSTRAINT {name}");
        }
        match &option.option {
            ColumnOption::NotNull => {
                not_null = true;
                text += " NOT NULL";
            }
            ColumnOption::Null => text += " NULL",
            ColumnOption::Default(expr) => {
                def.default = Some(default_value(expr, ty)?);
                text += &format!(" DEFAULT {expr}");
            }
            ColumnOption::PrimaryKey(_) => {
                is_key = true;
                text += " PRIMARY KEY";
            }
            ColumnOption::Unique(_) => {
                is_unique = true;
                text += " UNIQUE";
            }
            ColumnOption::Check(_) | ColumnOption::ForeignKey(_) => {
                return Err(no_such_rule(&option.option));
            }
            other => return Err(Error::new(format!("{other} is not supported"))),
        }
    }
    def.nullable = !not_null && !is_key;
    if let Some(value) = &def.default {
        if *value == Value::Null && !def.nullable {
            return Err(Error::new("DEFAULT NULL, but it cannot be NULL"));
        }
        if let Some(max) = def.max_bytes
            && byte_length(value) > max as usize
        {
            return Err(Error::new(format!("the default is longer than {ty}")));
        }
    }
    Ok(Column {
        def,
        is_key,
        is_unique,
        text,
    })
}

fn no_such_rule(rule: &impl std::fmt::Display) -> Error {
    Error::new(format!(
        "{rule} is not supported. fdb does not check such rules, so they belong in the commands \
         that change rows"
    ))
}

fn table(
    create: &ast::CreateTable,
    name: &Ident,
    statement: &ast::Statement,
    types: &mut Types,
) -> Result<TableDef> {
    let table_name = name_of(name);
    let lower = table_name.to_lowercase();
    if let Some(prefix) = RESERVED.iter().find(|prefix| lower.starts_with(**prefix)) {
        return Err(Error::new(format!("names with '{prefix}' are reserved")));
    }
    let mut columns: Vec<ColumnDef> = Vec::new();
    let (mut keys, mut unique) = (Vec::new(), Vec::new());
    let mut parts = Vec::new();
    for from in &create.columns {
        let place = |err: Error| {
            let name = name_of(&from.name);
            err.about(format!("column '{name}'")).or_at(from.name.span)
        };
        let column = column(from, types).map_err(place)?;
        if columns.iter().any(|other| other.name == column.def.name) {
            return Err(place(Error::new("it is there twice")));
        }
        if column.is_key {
            keys.push(vec![columns.len()]);
        }
        if column.is_unique {
            unique.push(vec![columns.len()]);
        }
        columns.push(column.def);
        parts.push(column.text);
    }
    for constraint in &create.constraints {
        let (what, constraint_name, listed, into) = match constraint {
            TableConstraint::PrimaryKey(key) => ("PRIMARY KEY", &key.name, &key.columns, &mut keys),
            TableConstraint::Unique(index) => ("UNIQUE", &index.name, &index.columns, &mut unique),
            other => return Err(no_such_rule(other)),
        };
        into.push(listed_columns(what, listed, &columns)?);
        let list: Vec<_> = listed.iter().map(|listed| &listed.column.expr).collect();
        let list: Vec<_> = list.iter().map(ToString::to_string).collect();
        let named = constraint_name
            .as_ref()
            .map(|name| format!("CONSTRAINT {name} "));
        let named = named.unwrap_or_default();
        parts.push(format!("{named}{what} ({})", list.join(", ")));
    }
    let (options, sync, large) = options(&create.table_options)?;
    let text = format!("CREATE TABLE {name} ({}){options}", parts.join(", "));
    check_complete(&text, statement)?;

    let key = match keys.len() {
        0 => {
            return Err(Error::new(
                "it has no primary key. Without one, nobody can tell which row was changed",
            ));
        }
        1 => keys.remove(0),
        _ => return Err(Error::new("it has more than one primary key")),
    };
    for &no in &key {
        columns[no].nullable = false;
        if columns[no].default == Some(Value::Null) {
            let text = format!("'{}' is in the primary key, but is NULL", columns[no].name);
            return Err(Error::new(text));
        }
    }
    let table = TableDef {
        name: table_name,
        columns,
        key,
        unique,
        sync,
        large,
    };
    if table.sync.is_shared() {
        check_shared(&table)?;
    }
    // Names that fdb refuses, and whatever else a query over this table would find.
    LocalQuery::new(&[table.local_table()], &[], "SELECT 1", None)?;
    Ok(table)
}

/// The columns of a `PRIMARY KEY (...)` or `UNIQUE (...)`. What else could be in the list is not
/// printed again, so the statement is not complete then.
fn listed_columns(
    what: &str,
    listed: &[ast::IndexColumn],
    columns: &[ColumnDef],
) -> Result<Vec<usize>> {
    let mut found = Vec::new();
    for listed in listed {
        let Expr::Identifier(ident) = &listed.column.expr else {
            let text = format!("{what}: '{}' is not a column", listed.column.expr);
            return Err(Error::new(text));
        };
        let name = name_of(ident);
        let Some(no) = columns.iter().position(|column| column.name == name) else {
            let text = format!("{what}: it has no column '{name}'");
            return Err(Error::at(ident.span, text));
        };
        if found.contains(&no) {
            let text = format!("{what}: '{name}' is there twice");
            return Err(Error::at(ident.span, text));
        }
        found.push(no);
    }
    Ok(found)
}

/// The options as text, and what they say.
fn options(from: &CreateTableOptions) -> Result<(String, SyncMode, bool)> {
    let options = match from {
        CreateTableOptions::None => &[][..],
        CreateTableOptions::With(options) => options,
        other => return Err(Error::new(format!("{other} is not supported"))),
    };
    let (mut sync, mut large) = (None, None);
    for option in options {
        let SqlOption::KeyValue { key, value } = option else {
            return Err(Error::new(format!("the option {option} needs a value")));
        };
        let ident = single_ident(key)?;
        let literal = match value {
            Expr::Value(value) => Some(&value.value),
            _ => None,
        };
        let known = match (name_of(ident).as_str(), literal) {
            ("sync", Some(ast::Value::SingleQuotedString(mode))) => sync
                .replace(sync_mode(mode).map_err(|err| err.or_at(ident.span))?)
                .is_none(),
            ("sync", _) => {
                let text = format!("the value of sync needs quotes: sync = '{value}'");
                return Err(Error::at(ident.span, text));
            }
            ("large", Some(ast::Value::Boolean(yes))) => large.replace(*yes).is_none(),
            ("large", _) => {
                let text = format!("large must be true or false, not {value}");
                return Err(Error::at(ident.span, text));
            }
            (other, _) => {
                let text = format!("there is no option '{other}', only sync and large");
                return Err(Error::at(ident.span, text));
            }
        };
        if !known {
            return Err(Error::at(ident.span, format!("{key} is there twice")));
        }
    }
    let text = match from {
        CreateTableOptions::None => String::new(),
        _ => format!(" {from}"),
    };
    Ok((text, sync.unwrap_or_default(), large.unwrap_or_default()))
}

fn sync_mode(name: &str) -> Result<SyncMode> {
    let found = SyncMode::ALL.into_iter().find(|mode| mode.name() == name);
    found.ok_or_else(|| {
        let known = SyncMode::ALL.map(|mode| format!("'{}'", mode.name()));
        let hint = match name {
            "merge" => ". For merging, say how: ",
            _ => ". Possible are ",
        };
        let known = known
            .iter()
            .filter(|mode| name != "merge" || mode.starts_with("'merge"));
        let known: Vec<_> = known.map(String::as_str).collect();
        Error::new(format!(
            "there is no sync mode '{name}'{hint}{}",
            known.join(", ")
        ))
    })
}

/// The rules of `frt-sync` for keys and unique indexes.
fn check_shared(table: &TableDef) -> Result<()> {
    let key = ("the primary key", &table.key);
    let unique = table.unique.iter().map(|columns| ("UNIQUE", columns));
    for (what, columns) in std::iter::once(key).chain(unique) {
        let named: Vec<_> = columns.iter().map(|&no| &table.columns[no]).collect();
        let first = named.first().filter(|column| column.name == SPACE);
        let Some(space) = first else {
            let mut names: Vec<_> = named.iter().map(|column| column.name.as_str()).collect();
            names.retain(|name| *name != SPACE);
            names.insert(0, SPACE);
            return Err(Error::new(format!(
                "{what} of a shared table must begin with the column 'space': ({}). If the rows \
                 stay on this device, write WITH (sync = 'none')",
                names.join(", ")
            )));
        };
        if space.data_type != DataType::UInt64 || space.nullable {
            return Err(Error::new(
                "'space' of a shared table must be BIGINT UNSIGNED NOT NULL",
            ));
        }
        for column in named {
            if column.data_type.is_varlen() && column.max_bytes.is_none() {
                return Err(Error::new(format!(
                    "'{}' is in {what} of a shared table and needs a maximum length, for example \
                     VARCHAR(100)",
                    column.name
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "parse_tests.rs"]
mod tests;
