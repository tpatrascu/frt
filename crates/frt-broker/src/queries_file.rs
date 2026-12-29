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

const FIRST_LINE: &str = "-- frt queries 1";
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

    fn list(&self, kind: Kind) -> &[Query] {
        match kind {
            Kind::Query => &self.queries,
            Kind::Live => &self.live,
            Kind::Statement => &self.statements,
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
    if text.lines().next() != Some(FIRST_LINE) {
        return Err(format!("expected {FIRST_LINE}"));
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

/// Which SQL in a package has a problem. The numbers are those of the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteError {
    /// The position of the database, and the number of the SQL in it. `None` if it is about the file
    /// as a whole.
    pub item: Option<(usize, Kind, usize)>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Query,
    Live,
    Statement,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Query => "query",
            Self::Live => "live",
            Self::Statement => "statement",
        }
    }
}

/// Write the `queries.sql` of a package, for the build tool. [`parse`] has read it again, and found
/// the same.
pub fn write(databases: &[(&str, Package<'_>)]) -> Result<String, WriteError> {
    let whole = |reason: String| WriteError { item: None, reason };
    let names: Vec<_> = databases
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    let mut out = format!("{FIRST_LINE}\n");
    for (position, (name, package)) in databases.iter().enumerate() {
        if databases.len() > 1 {
            out.push_str(&format!("\n-- database {name}\n"));
        }
        let lists = [
            (Kind::Query, package.queries),
            (Kind::Live, package.live),
            (Kind::Statement, package.statements),
        ];
        for (kind, list) in lists {
            for (number, query) in list.iter().enumerate() {
                // Alone, so that a problem has a number.
                let text = item_text(kind, number, query);
                let alone = format!("{FIRST_LINE}\n{}", item_text(kind, 0, query));
                let read = on_deep_stack(|| parse(&alone, name, &[(*name).to_owned()]));
                let error = |reason| WriteError {
                    item: Some((position, kind, number)),
                    reason,
                };
                let read = read.map_err(error)?;
                if read.list(kind) != [query.clone()] {
                    return Err(error("its text would be read as something else".into()));
                }
                out.push_str(&text);
            }
        }
        for index in package.indexes {
            out.push_str(&format!(
                "-- index {}({})\n",
                index.table,
                index.columns.join(", ")
            ));
        }
    }
    for (name, package) in databases {
        let read = on_deep_stack(|| parse(&out, name, &names)).map_err(whole)?;
        let same = read.queries == package.queries
            && read.live == package.live
            && read.statements == package.statements
            && read.indexes == package.indexes;
        if !same {
            return Err(whole(format!(
                "the queries of '{name}' would not be read the same"
            )));
        }
    }
    Ok(out)
}

fn item_text(kind: Kind, number: usize, query: &Query) -> String {
    let params: Vec<_> = query.params.iter().map(|&ty| type_name(ty)).collect();
    let params = params.join(", ");
    let space = if params.is_empty() { "" } else { " " };
    format!(
        "\n-- {} {number}:{space}{params}\n{}\n",
        kind.name(),
        query.sql
    )
}

/// The opposite of [`param`]
fn type_name(ty: ColumnType) -> String {
    match ty {
        ColumnType::Bool => "bool".into(),
        ColumnType::Int32 => "int32".into(),
        ColumnType::Int64 => "int64".into(),
        ColumnType::UInt64 => "uint64".into(),
        ColumnType::Float32 => "float32".into(),
        ColumnType::Float64 => "float64".into(),
        ColumnType::Timestamp => "timestamp".into(),
        ColumnType::Text { max_bytes } => format!("text({max_bytes})"),
        ColumnType::Bytes { max_bytes } => format!("bytes({max_bytes})"),
    }
}

/// Parsing and dropping a long, left-associative expression can need a deep stack.
pub(crate) fn on_deep_stack<T: Send>(
    run: impl FnOnce() -> Result<T, String> + Send,
) -> Result<T, String> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(256 << 20)
            .spawn_scoped(scope, run)
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "queries.sql parser failed")?
    })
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
    fn what_was_written_is_read_the_same() {
        use ColumnType::*;
        let types = [
            Bool,
            Int32,
            Int64,
            UInt64,
            Float32,
            Float64,
            Timestamp,
            Text { max_bytes: 12 },
            Bytes {
                max_bytes: u32::MAX,
            },
        ];
        let queries = [
            Query::new("SELECT 'a\n-- query 1:\nb', $1", &types),
            Query::new("SELECT 1 /* a\n-- live 0:\n*/ + 1", &[]),
        ];
        let live = [Query::new(
            "SELECT id\n  FROM t -- here\n  WHERE a = $1",
            &types[2..3],
        )];
        let statements = [Query::new("DELETE FROM t", &[])];
        let indexes = [Index::new("t", &["a", "b"])];
        let full = Package {
            queries: &queries,
            live: &live,
            statements: &statements,
            indexes: &indexes,
        };
        let few = Package {
            live: &live,
            ..Package::default()
        };
        // `write` compares everything itself.
        for all in [
            &[("tasks", full)][..],
            &[
                ("tasks", few),
                ("none", Package::default()),
                ("lists", full),
            ],
        ] {
            let text = write(all).unwrap();
            assert_eq!(text.contains("-- database"), all.len() > 1);
        }

        let error = |sql: &str| {
            let live = [live[0].clone(), Query::new(sql, &[])];
            let package = Package { live: &live, ..few };
            write(&[("lists", few), ("tasks", package)]).unwrap_err()
        };
        for sql in [
            "SELECT 1\n-- live 1:\nSELECT 2",
            "SELECT 1\n-- a comment",
            "-- index t(a)\nSELECT 1",
            " SELECT 1",
            "DELETE FROM t",
            "SELECT 1; SELECT 2",
            "SELECT '",
            "",
            &format!("SELECT '{}'", "a".repeat(MAX_SQL)),
        ] {
            assert_eq!(error(sql).item, Some((1, Kind::Live, 1)), "{sql}");
        }
        let many = vec![statements[0].clone(); MAX_ITEMS + 1];
        let package = Package {
            statements: &many,
            ..Package::default()
        };
        assert_eq!(write(&[("tasks", package)]).unwrap_err().item, None);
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
