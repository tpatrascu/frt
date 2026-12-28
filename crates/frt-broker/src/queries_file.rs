//! V1 queries.sql. Only the store host reads SQL. A directive starts at column one,
//! outside quoted strings and block comments. Queries, live queries and statements are
//! numbered separately in each database. The item budgets apply to the entire file.

use std::collections::BTreeMap;

use frt_package::manifest::{MAX_SQL_IDENT_LEN, validate_db_name};
use frt_store::app::{Package, Query};
use frt_store::index::Index;
use frt_sync::schema::ColumnType;
use sqlparser::ast::Statement;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, Tokenizer, Whitespace};

const MAX_SQL: usize = 16 << 10;
const MAX_ITEMS: usize = 1_000;
const MAX_PARAMS: usize = 64;

#[derive(Default)]
pub(crate) struct Queries {
    queries: Vec<Query>,
    live: Vec<Query>,
    statements: Vec<Query>,
    indexes: Vec<Index>,
}

impl Queries {
    pub fn package(&self) -> Package<'_> {
        Package {
            queries: &self.queries,
            live: &self.live,
            statements: &self.statements,
            indexes: &self.indexes,
        }
    }
}

fn param(text: &str) -> Result<ColumnType, String> {
    Ok(match text {
        "bool" => ColumnType::Bool,
        "int32" => ColumnType::Int32,
        "int64" => ColumnType::Int64,
        "uint64" => ColumnType::UInt64,
        "float32" => ColumnType::Float32,
        "float64" => ColumnType::Float64,
        "timestamp" => ColumnType::Timestamp,
        _ => {
            let bad = || format!("invalid parameter type '{text}'");
            let (kind, size) = text
                .strip_suffix(')')
                .and_then(|s| s.split_once('('))
                .ok_or_else(bad)?;
            let max_bytes = size
                .parse::<u32>()
                .ok()
                .filter(|n| *n > 0 && size.bytes().all(|b| b.is_ascii_digit()))
                .ok_or_else(bad)?;
            match kind {
                "text" => ColumnType::Text { max_bytes },
                "bytes" => ColumnType::Bytes { max_bytes },
                _ => return Err(bad()),
            }
        }
    })
}

fn index(text: &str) -> Result<Index, String> {
    let (table, columns) = text
        .strip_suffix(')')
        .and_then(|s| s.split_once('('))
        .ok_or("expected index table(columns)")?;
    let names: Vec<_> = columns.split(',').map(str::trim).collect();
    for name in std::iter::once(table).chain(names.iter().copied()) {
        if name.is_empty()
            || name.len() > MAX_SQL_IDENT_LEN
            || name.as_bytes()[0].is_ascii_digit()
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err("invalid index name".into());
        }
    }
    Ok(Index::new(table, &names))
}

fn item(list: &mut Vec<Query>, header: &str, body: &str, query: bool) -> Result<(), String> {
    let (number, params) = header.split_once(':').ok_or("missing parameter list")?;
    if number != list.len().to_string() {
        return Err(format!("expected item {}", list.len()));
    }
    let mut types = Vec::new();
    if !params.trim().is_empty() {
        for ty in params.split(',') {
            if types.len() == MAX_PARAMS {
                return Err("too many parameters".into());
            }
            types.push(param(ty.trim())?);
        }
    }
    let sql = body.trim();
    let parsed = Parser::parse_sql(&PostgreSqlDialect {}, sql).map_err(|e| e.to_string())?;
    match parsed.as_slice() {
        [Statement::Query(_)] if query => {}
        [Statement::Insert(_) | Statement::Update(_) | Statement::Delete(_)] if !query => {}
        _ => return Err("expected exactly one SQL item of the declared kind".into()),
    }
    list.push(Query::new(sql, &types));
    Ok(())
}

pub(crate) fn parse(text: &str, name: &str, declared: &[String]) -> Result<Queries, String> {
    let mut dbs = BTreeMap::new();
    for db in declared {
        validate_db_name(db, 0).map_err(|e| e.to_string())?;
        if dbs.insert(db.as_str(), Queries::default()).is_some() {
            return Err("duplicate database name".into());
        }
    }
    if !dbs.contains_key(name) {
        return Err("database was not declared".into());
    }
    if text.lines().next() != Some("-- frt queries 1") {
        return Err("expected -- frt queries 1".into());
    }

    // Use SQL's own lexer so a directive-looking line inside a literal is data.
    let tokens = Tokenizer::new(&PostgreSqlDialect {}, text)
        .tokenize_with_location()
        .map_err(|e| e.to_string())?;
    let lines: Vec<_> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .chain([text.len()])
        .collect();
    let mut starts = tokens
        .iter()
        .filter_map(|t| match &t.token {
            Token::Whitespace(Whitespace::SingleLineComment { prefix, .. })
                if prefix == "--" && t.span.start.column == 1 =>
            {
                Some(t.span.start.line as usize - 1)
            }
            _ => None,
        })
        .peekable();
    let mut current = (declared.len() == 1).then_some(name);
    let (mut queries, mut live, mut statements) = (0, 0, 0);
    while let Some(line) = starts.next() {
        let header = text[lines[line]..lines[line + 1]].trim_end_matches(['\r', '\n']);
        let end = starts.peek().map_or(text.len(), |&next| lines[next]);
        let body = &text[lines[line + 1]..end];
        if header.len() > MAX_SQL || body.strip_suffix('\n').unwrap_or(body).len() > MAX_SQL {
            return Err("SQL item too long".into());
        }
        let directive = header
            .trim_end()
            .strip_prefix("-- ")
            .ok_or("invalid directive")?;
        if !body.trim().is_empty()
            && !directive.starts_with("query ")
            && !directive.starts_with("live ")
            && !directive.starts_with("statement ")
        {
            return Err("SQL without a query, live or statement header".into());
        }
        if line == 0 {
            continue;
        }
        if let Some(db) = directive.strip_prefix("database ") {
            if !dbs.contains_key(db) {
                return Err(format!("unknown database '{db}'"));
            }
            current = Some(db);
            continue;
        }
        let target = dbs
            .get_mut(current.ok_or("database directive required")?)
            .ok_or("unknown database")?;
        if let Some(args) = directive.strip_prefix("query ") {
            queries += 1;
            if queries > MAX_ITEMS {
                return Err("too many queries".into());
            }
            item(&mut target.queries, args, body, true)?;
        } else if let Some(args) = directive.strip_prefix("live ") {
            live += 1;
            if live > MAX_ITEMS {
                return Err("too many live queries".into());
            }
            item(&mut target.live, args, body, true)?;
        } else if let Some(args) = directive.strip_prefix("statement ") {
            statements += 1;
            if statements > MAX_ITEMS {
                return Err("too many statements".into());
            }
            item(&mut target.statements, args, body, false)?;
        } else if let Some(args) = directive.strip_prefix("index ") {
            target.indexes.push(index(args)?);
        } else {
            return Err(format!("unknown directive at line {}", line + 1));
        }
    }
    dbs.remove(name).ok_or("unknown database".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    const HEADER: &str = "-- frt queries 1\n";

    #[test]
    fn scopes_literals_types_and_limits() {
        let dbs = ["tasks".into(), "lists".into()];
        let body = "-- query 0: bool,int32,int64,uint64,float32,float64,timestamp,text(12),bytes(2)\nSELECT 'a\n-- query 1:\nb';\n-- live 0: int64\nSELECT a FROM t WHERE b = $1;\n-- statement 0:\nDELETE FROM t;\n-- index t(a, b)";
        let text =
            format!("{HEADER}-- database lists\n-- query 0:\nSELECT 2;\n-- database tasks\n{body}");
        let got = parse(&text, "tasks", &dbs).unwrap();
        assert_eq!(got.queries.len(), 1);
        assert_eq!(got.queries[0].params.len(), 9);
        assert!(got.queries[0].sql.contains("-- query 1:"));
        assert_eq!(got.statements.len(), 1);
        assert_eq!(got.live.len(), 1);
        assert_eq!(got.live[0].params, [ColumnType::Int64]);
        assert_eq!(got.package().live.len(), 1);
        assert_eq!(got.indexes, [Index::new("t", &["a", "b"])]);
        assert_eq!(
            parse(&text, "lists", &dbs).unwrap().queries[0].sql,
            "SELECT 2;"
        );
        assert!(parse(&format!("{HEADER}{body}"), "tasks", &dbs).is_err());
        let one = |s: &str| parse(&format!("{HEADER}{s}"), "tasks", &dbs[..1]);
        assert!(one(body).is_ok());
        for bad in [
            "-- query 1:\nSELECT 1",
            "-- query 0: text(0)\nSELECT 1",
            "-- query 0: bytes(4294967296)\nSELECT 1",
            "-- query 0:\nSELECT 1; SELECT 2",
            "-- query 0:\nSELECT 'abc\n-- query 1:\nSELECT 2",
            "-- statement 0:\nSELECT 1",
            "-- live 1:\nSELECT 1",
            "-- live 0:\nDELETE FROM t",
            "-- index t()",
            "-- database other",
            "-- query 0:",
            "SELECT 1",
        ] {
            assert!(one(bad).is_err(), "{bad}");
        }
        assert!(one(&format!("-- query 0: {}bool\nSELECT 1", "bool,".repeat(64))).is_err());
        assert!(one(&format!("-- query 0:\nSELECT '{}'", "a".repeat(MAX_SQL))).is_err());
        for (kind, sql) in [
            ("query", "SELECT 1"),
            ("live", "SELECT 1"),
            ("statement", "DELETE FROM t"),
        ] {
            let mut s = String::new();
            for n in 0..=MAX_ITEMS {
                s += &format!("-- {kind} {n}:\n{sql};\n");
            }
            assert!(one(&s).is_err());
        }
    }

    #[test]
    fn seeded_random_files() {
        let mut seed = 0x7a23_485a_01b4_987fu64;
        let mut random = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize
        };
        let dbs = ["t".into()];
        for _ in 0..100_000 {
            let mut s = String::from(HEADER);
            let tails = [
                "",
                "-- query 0:\nSELECT ",
                "-- statement 0:\n",
                "-- live 0:\nSELECT ",
                "-- index ",
                "-- query 0: ",
                "-- database ",
            ];
            s.push_str(tails[random() % tails.len()]);
            for _ in 0..random() % 60 {
                s.push(char::from((random() % 128) as u8));
            }
            let _ = parse(&s, "t", &dbs);
        }
    }
}
