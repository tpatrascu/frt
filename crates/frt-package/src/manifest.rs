//! Strict manifest parser (`manifest.toml`), grammar of needs, `TableGrant` conversion,
//! update need comparison, and runtime capability checks.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use crate::index::MAX_MANIFEST_BYTES;
use crate::path::{MANIFEST_PATH, SCHEMA_PATH};
use crate::verify::VerifiedHeader;
use crate::{format_publisher_key, parse_publisher_key};

/// Supported runtime version for V1 packages.
pub const SUPPORTED_RUNTIME_VERSION: u64 = 1;

/// Maximum UTF-8 character length of an application name (`[app].name`).
pub const MAX_APP_NAME_CHARS: usize = 64;

/// Maximum ASCII byte length of a database name (`[database.<name>]`).
pub const MAX_DB_NAME_LEN: usize = 64;

/// Maximum ASCII byte length of a table or column identifier in needs.
pub const MAX_SQL_IDENT_LEN: usize = 64;

/// Maximum number of characters in a reason of the developer.
pub const MAX_REASON_CHARS: usize = 200;

/// Maximum UTF-8 byte length of a `where` condition expression (matches `frt-store`).
pub const MAX_CONDITION_BYTES: usize = 4_096;

/// Maximum ASCII byte length of an interface name.
pub const MAX_INTERFACE_NAME_LEN: usize = 128;

/// Maximum ASCII byte length of an outside connector server origin.
pub const MAX_SERVER_URL_LEN: usize = 256;

/// Domain separator for computing deterministic database IDs (`databases/<id>/`).
pub const DATABASE_ID_DOMAIN: &[u8] = b"frt-db-id-v1\0";

/// Classification of a manifest parsing or validation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestErrorKind {
    TooLarge,
    InvalidUtf8,
    Syntax,
    DuplicateTable,
    DuplicateKey,
    UnknownSection,
    UnknownKey,
    MissingSection,
    MissingKey,
    TypeMismatch,
    InvalidValue,
    InvalidNeed,
    MultipleDefiningDatabases,
    DuplicateDatabaseTarget,
    MissingPackageFile,
    PublisherMismatch,
}

/// Error returned while parsing or validating `manifest.toml` or `frt.toml`, always carrying a
/// 1-indexed line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    /// `manifest.toml` or `frt.toml`.
    pub file: &'static str,
    pub line: usize,
    pub kind: ManifestErrorKind,
    pub message: String,
}

impl ManifestError {
    pub(crate) fn new(line: usize, kind: ManifestErrorKind, message: impl Into<String>) -> Self {
        Self {
            file: MANIFEST_PATH,
            line: line.max(1),
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn in_file(self, file: &'static str) -> Self {
        Self { file, ..self }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} line {}: {}", self.file, self.line, self.message)
    }
}

impl std::error::Error for ManifestError {}

/// Parsed and validated `manifest.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub app: AppMeta,
    pub databases: Vec<DatabaseDecl>,
    pub provides: Vec<InterfaceDecl>,
    pub wants: Vec<InterfaceDecl>,
    pub rights: RightsDecl,
    pub outside: Vec<OutsideDecl>,
    /// Why the app needs something, in the words of its developer.
    pub reasons: Vec<Reason>,
}

/// One line of `[reasons]`. The prompt shows the text as a quotation of the developer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// A verb with a table, such as `delete tasks`, or a right, such as `notifications`.
    pub need: String,
    pub text: String,
}

/// `[app]` metadata identifying the package and its target runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppMeta {
    pub name: String,
    pub publisher: [u8; 32],
    pub version: u64,
    pub runtime: u64,
}

/// Canonical identity of a database across publishers and apps.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DatabaseRef {
    pub publisher: [u8; 32],
    pub app_name: String,
    pub db_name: String,
}

impl DatabaseRef {
    /// Deterministic 32-byte database identifier (`databases/<hex>/`).
    pub fn id(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        hasher.update(DATABASE_ID_DOMAIN);
        hasher.update(&self.publisher);
        hasher.update(&(self.app_name.len() as u32).to_le_bytes());
        hasher.update(self.app_name.as_bytes());
        hasher.update(&(self.db_name.len() as u32).to_le_bytes());
        hasher.update(self.db_name.as_bytes());
        *hasher.finalize().as_bytes()
    }
}

impl fmt::Display for DatabaseRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}/{}/{}",
            format_publisher_key(&self.publisher),
            self.app_name,
            self.db_name
        )
    }
}

/// Whether a `[database.<name>]` section defines a new database or uses an existing one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseSource {
    Defines { schema_path: String },
    Uses(DatabaseRef),
}

/// One parsed `[database.<name>]` section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseDecl {
    /// Local section name from `[database.<name>]`.
    pub name: String,
    pub source: DatabaseSource,
    /// Canonical database identity (self `(publisher, app_name, name)` for `defines`, or the
    /// referenced database for `uses`).
    pub target: DatabaseRef,
    pub needs: Vec<DatabaseNeed>,
    pub optional: Vec<DatabaseNeed>,
}

/// A single entry in `[database.<name>].needs` or `[database.<name>].optional`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DatabaseNeed {
    Read {
        table: String,
        columns: Vec<String>,
        condition: Option<String>,
    },
    Insert {
        table: String,
        columns: Vec<String>,
    },
    Update {
        table: String,
        columns: Vec<String>,
    },
    Delete {
        table: String,
    },
    OwnQueries,
}

impl DatabaseNeed {
    /// What a reason in `[reasons]` names: the verb with the table.
    pub fn subject(&self) -> String {
        match self {
            Self::Read { table, .. } => format!("read {table}"),
            Self::Insert { table, .. } => format!("insert {table}"),
            Self::Update { table, .. } => format!("update {table}"),
            Self::Delete { table } => format!("delete {table}"),
            Self::OwnQueries => "own queries".into(),
        }
    }
}

impl fmt::Display for DatabaseNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read {
                table,
                columns,
                condition: None,
            } => write!(f, "read {table}({})", columns.join(", ")),
            Self::Read {
                table,
                columns,
                condition: Some(cond),
            } => write!(f, "read {table}({}) where {cond}", columns.join(", ")),
            Self::Insert { table, columns } => write!(f, "insert {table}({})", columns.join(", ")),
            Self::Update { table, columns } => write!(f, "update {table}({})", columns.join(", ")),
            Self::Delete { table } => write!(f, "delete {table}"),
            Self::OwnQueries => write!(f, "own queries"),
        }
    }
}

/// Store-level table rights produced from `needs` + accepted optional items.
///
/// Matches `frt_store::TableGrant` field-for-field without pulling `fdb` or `sqlparser` into
/// `frt-package`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableGrant {
    pub table: String,
    pub read: Vec<String>,
    pub insert: Vec<String>,
    pub update: Vec<String>,
    pub delete: bool,
    pub condition: Option<String>,
}

/// One `[[provides]]` or `[[wants]]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceDecl {
    pub interface: String,
    pub optional: bool,
}

/// A runtime right named in `[rights].needs` or `[rights].optional`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Right {
    ThreeD,
    Notifications,
    Jit,
    Background,
}

impl Right {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ThreeD => "3d",
            Self::Notifications => "notifications",
            Self::Jit => "jit",
            Self::Background => "background",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "3d" => Some(Self::ThreeD),
            "notifications" => Some(Self::Notifications),
            "jit" => Some(Self::Jit),
            "background" => Some(Self::Background),
            _ => None,
        }
    }
}

impl fmt::Display for Right {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `[rights]` section.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RightsDecl {
    pub needs: Vec<Right>,
    pub optional: Vec<Right>,
}

/// Target of an `[[outside]]` connector declaration.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OutsideServer {
    /// User enters the server address (`server = "ask"`).
    Ask,
    /// Fixed HTTPS origin (`https://<host>[:<port>]`).
    Origin(String),
}

impl fmt::Display for OutsideServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ask => f.write_str("ask"),
            Self::Origin(url) => f.write_str(url),
        }
    }
}

/// One `[[outside]]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideDecl {
    pub server: OutsideServer,
    pub optional: bool,
}

/// Overall classification of how manifest needs changed between two versions of an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeedsChange {
    Unchanged,
    Narrowed,
    Grew,
}

/// Column-bearing verb for reporting need deltas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NeedVerb {
    Read,
    Insert,
    Update,
}

impl fmt::Display for NeedVerb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read => f.write_str("read"),
            Self::Insert => f.write_str("insert"),
            Self::Update => f.write_str("update"),
        }
    }
}

/// One concrete difference between two versions' needed permissions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NeedDelta {
    Database(DatabaseRef),
    Table {
        database: DatabaseRef,
        table: String,
    },
    Column {
        database: DatabaseRef,
        table: String,
        verb: NeedVerb,
        column: String,
    },
    Delete {
        database: DatabaseRef,
        table: String,
    },
    OwnQueries {
        database: DatabaseRef,
    },
    /// A `where` condition was removed (`Some(old) -> None`), widening access.
    WhereRemoved {
        database: DatabaseRef,
        table: String,
        old: String,
    },
    /// A `where` condition changed (`Some(old) -> Some(new)` with `old != new`), treated as grown.
    WhereChanged {
        database: DatabaseRef,
        table: String,
        old: String,
        new: String,
    },
    /// A `where` condition was added (`None -> Some(new)`), narrowing access.
    WhereAdded {
        database: DatabaseRef,
        table: String,
        new: String,
    },
    Right(Right),
    ProvidedInterface(String),
    WantedInterface(String),
    OutsideConnector(OutsideServer),
}

impl fmt::Display for NeedDelta {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Database(db) => write!(f, "database {db}"),
            Self::Table { database, table } => write!(f, "table {table} in {database}"),
            Self::Column {
                database,
                table,
                verb,
                column,
            } => write!(f, "{verb} {table}({column}) in {database}"),
            Self::Delete { database, table } => write!(f, "delete {table} in {database}"),
            Self::OwnQueries { database } => write!(f, "own queries in {database}"),
            Self::WhereRemoved {
                database,
                table,
                old,
            } => write!(f, "removed 'where {old}' on {table} in {database}"),
            Self::WhereChanged {
                database,
                table,
                old,
                new,
            } => write!(
                f,
                "changed 'where {old}' to 'where {new}' on {table} in {database}"
            ),
            Self::WhereAdded {
                database,
                table,
                new,
            } => write!(f, "added 'where {new}' on {table} in {database}"),
            Self::Right(r) => write!(f, "right '{r}'"),
            Self::ProvidedInterface(iface) => write!(f, "provides interface '{iface}'"),
            Self::WantedInterface(iface) => write!(f, "wants interface '{iface}'"),
            Self::OutsideConnector(server) => write!(f, "outside connector '{server}'"),
        }
    }
}

/// Detailed comparison of needed permissions between an older and newer manifest version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NeedsDiff {
    pub change: NeedsChange,
    pub added: Vec<NeedDelta>,
    pub dropped: Vec<NeedDelta>,
}

/// A capability declared in a manifest that the B2 runtime cannot grant yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedItem {
    ProvidedInterface { interface: String },
    WantedInterface { interface: String },
    OutsideConnector { server: OutsideServer },
    Right(Right),
    OwnQueries { database: String },
}

impl fmt::Display for UnsupportedItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProvidedInterface { interface } => {
                write!(
                    f,
                    "providing interface '{interface}' is not supported by this runtime yet"
                )
            }
            Self::WantedInterface { interface } => {
                write!(
                    f,
                    "using interface '{interface}' is not supported by this runtime yet"
                )
            }
            Self::OutsideConnector { server } => {
                write!(
                    f,
                    "outside connector '{server}' is not supported by this runtime yet"
                )
            }
            Self::Right(right) => {
                write!(f, "right '{right}' is not supported by this runtime yet")
            }
            Self::OwnQueries { database } => {
                write!(
                    f,
                    "'own queries' on database '{database}' is not supported by this runtime yet"
                )
            }
        }
    }
}

/// Result of checking a manifest against what this runtime version (B2) can grant.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RuntimeSupport {
    /// Needed items that prevent installation.
    pub unsupported_needed: Vec<UnsupportedItem>,
    /// Optional items shown as unavailable on the installation page.
    pub unavailable_optional: Vec<UnsupportedItem>,
}

impl RuntimeSupport {
    /// Returns `true` if every needed item is supported by this runtime.
    pub fn is_installable(&self) -> bool {
        self.unsupported_needed.is_empty()
    }

    /// Returns `Ok(())` if installable, or a readable refusal reason listing unsupported needs.
    pub fn ensure_installable(&self) -> Result<(), String> {
        if self.unsupported_needed.is_empty() {
            return Ok(());
        }
        let reasons: Vec<String> = self
            .unsupported_needed
            .iter()
            .map(ToString::to_string)
            .collect();
        Err(format!(
            "package requires capabilities not available in this runtime: {}",
            reasons.join("; ")
        ))
    }
}

impl DatabaseDecl {
    /// Whether this database declares `"own queries"` in `needs`.
    pub fn needs_own_queries(&self) -> bool {
        self.needs
            .iter()
            .any(|n| matches!(n, DatabaseNeed::OwnQueries))
    }

    /// Whether this database declares `"own queries"` in `optional`.
    pub fn optional_own_queries(&self) -> bool {
        self.optional
            .iter()
            .any(|n| matches!(n, DatabaseNeed::OwnQueries))
    }

    /// Build the store [`TableGrant`] list from `needs` alone.
    pub fn needed_table_grants(&self) -> Vec<TableGrant> {
        self.table_grants(&[])
            .expect("validated needs must always produce valid TableGrants")
    }

    /// Build the store [`TableGrant`] list from `needs` plus the user's `accepted_optional` items.
    ///
    /// Every item in `accepted_optional` must appear in `self.optional`. Output table and column
    /// order is deterministic regardless of the order of `accepted_optional`.
    pub fn table_grants(
        &self,
        accepted_optional: &[DatabaseNeed],
    ) -> Result<Vec<TableGrant>, ManifestError> {
        for item in accepted_optional {
            if !self.optional.contains(item) {
                return Err(ManifestError::new(
                    1,
                    ManifestErrorKind::InvalidNeed,
                    format!(
                        "accepted optional item '{item}' is not declared in [database.{}].optional",
                        self.name
                    ),
                ));
            }
        }

        let mut order: Vec<String> = Vec::new();
        let mut grants: HashMap<String, TableGrant> = HashMap::new();

        let mut apply = |need: &DatabaseNeed| match need {
            DatabaseNeed::Read {
                table,
                columns,
                condition,
            } => {
                let entry = grants.entry(table.clone()).or_insert_with(|| {
                    order.push(table.clone());
                    TableGrant {
                        table: table.clone(),
                        condition: condition.clone(),
                        ..TableGrant::default()
                    }
                });
                if entry.condition.is_none() && entry.read.is_empty() {
                    entry.condition = condition.clone();
                }
                for col in columns {
                    if !entry.read.contains(col) {
                        entry.read.push(col.clone());
                    }
                }
            }
            DatabaseNeed::Insert { table, columns } => {
                let entry = grants.entry(table.clone()).or_insert_with(|| {
                    order.push(table.clone());
                    TableGrant {
                        table: table.clone(),
                        ..TableGrant::default()
                    }
                });
                for col in columns {
                    if !entry.insert.contains(col) {
                        entry.insert.push(col.clone());
                    }
                }
            }
            DatabaseNeed::Update { table, columns } => {
                let entry = grants.entry(table.clone()).or_insert_with(|| {
                    order.push(table.clone());
                    TableGrant {
                        table: table.clone(),
                        ..TableGrant::default()
                    }
                });
                for col in columns {
                    if !entry.update.contains(col) {
                        entry.update.push(col.clone());
                    }
                }
            }
            DatabaseNeed::Delete { table } => {
                let entry = grants.entry(table.clone()).or_insert_with(|| {
                    order.push(table.clone());
                    TableGrant {
                        table: table.clone(),
                        ..TableGrant::default()
                    }
                });
                entry.delete = true;
            }
            DatabaseNeed::OwnQueries => {}
        };

        for need in &self.needs {
            apply(need);
        }
        for opt in &self.optional {
            if accepted_optional.contains(opt) {
                apply(opt);
            }
        }

        let mut result = Vec::with_capacity(order.len());
        for table in order {
            let tg = grants.remove(&table).unwrap();
            if tg.read.is_empty() && (!tg.insert.is_empty() || !tg.update.is_empty() || tg.delete) {
                return Err(ManifestError::new(
                    1,
                    ManifestErrorKind::InvalidNeed,
                    format!(
                        "write access on table '{}' in [database.{}] requires accepting 'read' on '{}'",
                        tg.table, self.name, tg.table
                    ),
                ));
            }
            for col in &tg.insert {
                if !tg.read.contains(col) {
                    return Err(ManifestError::new(
                        1,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'insert' column '{col}' on table '{}' in [database.{}] requires 'read' on '{col}'",
                            tg.table, self.name
                        ),
                    ));
                }
            }
            for col in &tg.update {
                if !tg.read.contains(col) {
                    return Err(ManifestError::new(
                        1,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'update' column '{col}' on table '{}' in [database.{}] requires 'read' on '{col}'",
                            tg.table, self.name
                        ),
                    ));
                }
            }
            result.push(tg);
        }
        Ok(result)
    }

    /// Filter a previous version's accepted optional items to those still declared in `self.optional`.
    pub fn preserve_accepted_optional(&self, previous: &[DatabaseNeed]) -> Vec<DatabaseNeed> {
        self.optional
            .iter()
            .filter(|opt| previous.contains(opt))
            .cloned()
            .collect()
    }
}

impl Manifest {
    /// Return the single `[database.<name>]` that `defines = "schema.sql"`, if any.
    pub fn defining_database(&self) -> Option<&DatabaseDecl> {
        self.databases
            .iter()
            .find(|db| matches!(db.source, DatabaseSource::Defines { .. }))
    }

    /// Look up a database declaration by its local section name (`[database.<name>]`).
    pub fn database_by_name(&self, name: &str) -> Option<&DatabaseDecl> {
        self.databases.iter().find(|db| db.name == name)
    }

    /// Look up a database declaration by its canonical [`DatabaseRef`].
    pub fn database_by_target(&self, target: &DatabaseRef) -> Option<&DatabaseDecl> {
        self.databases.iter().find(|db| &db.target == target)
    }

    /// Verify package-level invariants against a [`VerifiedHeader`]:
    /// - `[app].publisher` matches the Ed25519 signing key in the package index,
    /// - if a database has `defines = "schema.sql"`, `schema.sql` is present in the package.
    pub fn validate_against_header(&self, header: &VerifiedHeader) -> Result<(), ManifestError> {
        if &self.app.publisher != header.publisher() {
            return Err(ManifestError::new(
                1,
                ManifestErrorKind::PublisherMismatch,
                format!(
                    "manifest publisher {} does not match package signing key {}",
                    format_publisher_key(&self.app.publisher),
                    format_publisher_key(header.publisher()),
                ),
            ));
        }
        if let Some(def) = self.defining_database()
            && header.entry(SCHEMA_PATH).is_none()
        {
            return Err(ManifestError::new(
                1,
                ManifestErrorKind::MissingPackageFile,
                format!(
                    "[database.{}] defines \"{SCHEMA_PATH}\", but \"{SCHEMA_PATH}\" is missing from the package",
                    def.name
                ),
            ));
        }
        Ok(())
    }

    /// Compare needed permissions of `self` (older installed version) against `newer`.
    pub fn compare_needs(&self, newer: &Manifest) -> NeedsDiff {
        compare_needs(self, newer)
    }

    /// Report which declared capabilities are not supported by the B2 runtime yet.
    pub fn check_runtime_support(&self) -> RuntimeSupport {
        let mut report = RuntimeSupport::default();

        for db in &self.databases {
            if db.needs_own_queries() {
                report.unsupported_needed.push(UnsupportedItem::OwnQueries {
                    database: db.name.clone(),
                });
            }
            if db.optional_own_queries() {
                report
                    .unavailable_optional
                    .push(UnsupportedItem::OwnQueries {
                        database: db.name.clone(),
                    });
            }
        }

        for p in &self.provides {
            let item = UnsupportedItem::ProvidedInterface {
                interface: p.interface.clone(),
            };
            if p.optional {
                report.unavailable_optional.push(item);
            } else {
                report.unsupported_needed.push(item);
            }
        }

        for w in &self.wants {
            let item = UnsupportedItem::WantedInterface {
                interface: w.interface.clone(),
            };
            if w.optional {
                report.unavailable_optional.push(item);
            } else {
                report.unsupported_needed.push(item);
            }
        }

        for &r in &self.rights.needs {
            if !is_right_supported(r) {
                report.unsupported_needed.push(UnsupportedItem::Right(r));
            }
        }
        for &r in &self.rights.optional {
            if !is_right_supported(r) {
                report.unavailable_optional.push(UnsupportedItem::Right(r));
            }
        }

        for o in &self.outside {
            let item = UnsupportedItem::OutsideConnector {
                server: o.server.clone(),
            };
            if o.optional {
                report.unavailable_optional.push(item);
            } else {
                report.unsupported_needed.push(item);
            }
        }

        report
    }
}

fn is_right_supported(right: Right) -> bool {
    matches!(right, Right::Jit | Right::Background)
}

/// Compare needed permissions between `old` and `new` manifests for an update.
pub fn compare_needs(old: &Manifest, new: &Manifest) -> NeedsDiff {
    let mut added = Vec::new();
    let mut dropped = Vec::new();

    // 1. Databases matched by canonical DatabaseRef.
    let old_dbs: BTreeMap<&DatabaseRef, &DatabaseDecl> =
        old.databases.iter().map(|d| (&d.target, d)).collect();
    let new_dbs: BTreeMap<&DatabaseRef, &DatabaseDecl> =
        new.databases.iter().map(|d| (&d.target, d)).collect();

    for (&target, &new_db) in &new_dbs {
        match old_dbs.get(target) {
            None => added.push(NeedDelta::Database(target.clone())),
            Some(&old_db) => {
                compare_database_needs(target, old_db, new_db, &mut added, &mut dropped)
            }
        }
    }
    for &target in old_dbs.keys() {
        if !new_dbs.contains_key(target) {
            dropped.push(NeedDelta::Database(target.clone()));
        }
    }

    // 2. Needed rights.
    let old_rights: BTreeSet<Right> = old.rights.needs.iter().copied().collect();
    let new_rights: BTreeSet<Right> = new.rights.needs.iter().copied().collect();
    for &r in new_rights.difference(&old_rights) {
        added.push(NeedDelta::Right(r));
    }
    for &r in old_rights.difference(&new_rights) {
        dropped.push(NeedDelta::Right(r));
    }

    // 3. Needed provided interfaces.
    let old_prov: BTreeSet<&str> = old
        .provides
        .iter()
        .filter(|p| !p.optional)
        .map(|p| p.interface.as_str())
        .collect();
    let new_prov: BTreeSet<&str> = new
        .provides
        .iter()
        .filter(|p| !p.optional)
        .map(|p| p.interface.as_str())
        .collect();
    for &iface in new_prov.difference(&old_prov) {
        added.push(NeedDelta::ProvidedInterface(iface.to_owned()));
    }
    for &iface in old_prov.difference(&new_prov) {
        dropped.push(NeedDelta::ProvidedInterface(iface.to_owned()));
    }

    // 4. Needed wanted interfaces.
    let old_want: BTreeSet<&str> = old
        .wants
        .iter()
        .filter(|w| !w.optional)
        .map(|w| w.interface.as_str())
        .collect();
    let new_want: BTreeSet<&str> = new
        .wants
        .iter()
        .filter(|w| !w.optional)
        .map(|w| w.interface.as_str())
        .collect();
    for &iface in new_want.difference(&old_want) {
        added.push(NeedDelta::WantedInterface(iface.to_owned()));
    }
    for &iface in old_want.difference(&new_want) {
        dropped.push(NeedDelta::WantedInterface(iface.to_owned()));
    }

    // 5. Needed outside connectors.
    let old_out: BTreeSet<&OutsideServer> = old
        .outside
        .iter()
        .filter(|o| !o.optional)
        .map(|o| &o.server)
        .collect();
    let new_out: BTreeSet<&OutsideServer> = new
        .outside
        .iter()
        .filter(|o| !o.optional)
        .map(|o| &o.server)
        .collect();
    for &srv in new_out.difference(&old_out) {
        added.push(NeedDelta::OutsideConnector(srv.clone()));
    }
    for &srv in old_out.difference(&new_out) {
        dropped.push(NeedDelta::OutsideConnector(srv.clone()));
    }

    let change = if !added.is_empty() {
        NeedsChange::Grew
    } else if !dropped.is_empty() {
        NeedsChange::Narrowed
    } else {
        NeedsChange::Unchanged
    };

    NeedsDiff {
        change,
        added,
        dropped,
    }
}

fn compare_database_needs(
    target: &DatabaseRef,
    old_db: &DatabaseDecl,
    new_db: &DatabaseDecl,
    added: &mut Vec<NeedDelta>,
    dropped: &mut Vec<NeedDelta>,
) {
    match (old_db.needs_own_queries(), new_db.needs_own_queries()) {
        (false, true) => added.push(NeedDelta::OwnQueries {
            database: target.clone(),
        }),
        (true, false) => dropped.push(NeedDelta::OwnQueries {
            database: target.clone(),
        }),
        _ => {}
    }

    let old_grants = old_db.needed_table_grants();
    let new_grants = new_db.needed_table_grants();
    let old_tables: BTreeMap<&str, &TableGrant> =
        old_grants.iter().map(|g| (g.table.as_str(), g)).collect();
    let new_tables: BTreeMap<&str, &TableGrant> =
        new_grants.iter().map(|g| (g.table.as_str(), g)).collect();

    for (&table, &ng) in &new_tables {
        match old_tables.get(table) {
            None => added.push(NeedDelta::Table {
                database: target.clone(),
                table: table.to_owned(),
            }),
            Some(&og) => {
                compare_columns(
                    target,
                    table,
                    NeedVerb::Read,
                    &og.read,
                    &ng.read,
                    added,
                    dropped,
                );
                compare_columns(
                    target,
                    table,
                    NeedVerb::Insert,
                    &og.insert,
                    &ng.insert,
                    added,
                    dropped,
                );
                compare_columns(
                    target,
                    table,
                    NeedVerb::Update,
                    &og.update,
                    &ng.update,
                    added,
                    dropped,
                );
                match (og.delete, ng.delete) {
                    (false, true) => added.push(NeedDelta::Delete {
                        database: target.clone(),
                        table: table.to_owned(),
                    }),
                    (true, false) => dropped.push(NeedDelta::Delete {
                        database: target.clone(),
                        table: table.to_owned(),
                    }),
                    _ => {}
                }
                match (&og.condition, &ng.condition) {
                    (None, None) => {}
                    (Some(a), Some(b)) if a == b => {}
                    (Some(a), None) => added.push(NeedDelta::WhereRemoved {
                        database: target.clone(),
                        table: table.to_owned(),
                        old: a.clone(),
                    }),
                    (Some(a), Some(b)) => added.push(NeedDelta::WhereChanged {
                        database: target.clone(),
                        table: table.to_owned(),
                        old: a.clone(),
                        new: b.clone(),
                    }),
                    (None, Some(b)) => dropped.push(NeedDelta::WhereAdded {
                        database: target.clone(),
                        table: table.to_owned(),
                        new: b.clone(),
                    }),
                }
            }
        }
    }

    for &table in old_tables.keys() {
        if !new_tables.contains_key(table) {
            dropped.push(NeedDelta::Table {
                database: target.clone(),
                table: table.to_owned(),
            });
        }
    }
}

fn compare_columns(
    database: &DatabaseRef,
    table: &str,
    verb: NeedVerb,
    old_cols: &[String],
    new_cols: &[String],
    added: &mut Vec<NeedDelta>,
    dropped: &mut Vec<NeedDelta>,
) {
    let old_set: BTreeSet<&str> = old_cols.iter().map(String::as_str).collect();
    let new_set: BTreeSet<&str> = new_cols.iter().map(String::as_str).collect();
    for &col in new_set.difference(&old_set) {
        added.push(NeedDelta::Column {
            database: database.clone(),
            table: table.to_owned(),
            verb,
            column: col.to_owned(),
        });
    }
    for &col in old_set.difference(&new_set) {
        dropped.push(NeedDelta::Column {
            database: database.clone(),
            table: table.to_owned(),
            verb,
            column: col.to_owned(),
        });
    }
}

/// Parse `manifest.toml` from raw UTF-8 bytes, enforcing [`MAX_MANIFEST_BYTES`].
pub fn parse_manifest_bytes(bytes: &[u8]) -> Result<Manifest, ManifestError> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ManifestError::new(
            1,
            ManifestErrorKind::TooLarge,
            format!(
                "manifest.toml is too large: {} bytes (max {MAX_MANIFEST_BYTES})",
                bytes.len()
            ),
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| {
        ManifestError::new(
            1,
            ManifestErrorKind::InvalidUtf8,
            "manifest.toml is not valid UTF-8",
        )
    })?;
    parse_manifest(text)
}

/// Parse and validate a `manifest.toml` string using the strict TOML subset and need grammar.
pub fn parse_manifest(text: &str) -> Result<Manifest, ManifestError> {
    if text.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ManifestError::new(
            1,
            ManifestErrorKind::TooLarge,
            format!(
                "manifest.toml is too large: {} bytes (max {MAX_MANIFEST_BYTES})",
                text.len()
            ),
        ));
    }
    let doc = parse_toml_subset(text, false)?;
    build_manifest(doc)
}

// ============================================================================
// Strict TOML subset parser
// ============================================================================

#[derive(Debug, Clone)]
pub(crate) struct Spanned<T> {
    pub value: T,
    pub line: usize,
}

#[derive(Debug)]
pub(crate) enum TomlValue {
    Str(String),
    Int(u64),
    Bool(bool),
    StrArray(Vec<Spanned<String>>),
}

#[derive(Debug)]
pub(crate) enum SectionHeader {
    Standard {
        first: String,
        second: Option<String>,
        /// Only in `frt.toml`.
        third: Option<String>,
    },
    ArrayOfTables(String),
}

#[derive(Debug)]
pub(crate) struct TomlSection {
    pub header: SectionHeader,
    pub line: usize,
    pub entries: HashMap<String, Spanned<TomlValue>>,
}

pub(crate) struct TomlDoc {
    pub sections: Vec<TomlSection>,
}

/// The section whose keys are needs, and therefore in quotes.
pub(crate) const REASONS: &str = "reasons";

impl SectionHeader {
    fn is_reasons(&self) -> bool {
        matches!(self, Self::Standard { first, second: None, .. } if first == REASONS)
    }
}

struct TomlParser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    /// Whether `[database.<name>.only]` is possible.
    has_third_level: bool,
}

impl<'a> TomlParser<'a> {
    fn new(src: &'a str, has_third_level: bool) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            has_third_level,
        }
    }

    fn err(&self, kind: ManifestErrorKind, msg: impl Into<String>) -> ManifestError {
        ManifestError::new(self.line, kind, msg)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn skip_hws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn consume_newline_or_eof(&mut self) -> Result<bool, ManifestError> {
        match self.peek() {
            None => Ok(false),
            Some(b'\n') => {
                self.pos += 1;
                self.line += 1;
                Ok(true)
            }
            Some(b'\r') => {
                if self.bytes.get(self.pos + 1) == Some(&b'\n') {
                    self.pos += 2;
                    self.line += 1;
                    Ok(true)
                } else {
                    Err(self.err(
                        ManifestErrorKind::Syntax,
                        "bare carriage return '\\r' is not allowed",
                    ))
                }
            }
            Some(_) => Err(self.err(
                ManifestErrorKind::Syntax,
                "unexpected trailing tokens on line",
            )),
        }
    }

    fn skip_comment(&mut self) -> Result<(), ManifestError> {
        debug_assert_eq!(self.peek(), Some(b'#'));
        self.pos += 1;
        while let Some(ch) = self.rest().chars().next() {
            if ch == '\n' || ch == '\r' {
                break;
            }
            if ch.is_control() && ch != '\t' {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    "control character is not allowed inside a comment",
                ));
            }
            self.pos += ch.len_utf8();
        }
        Ok(())
    }

    fn finish_line(&mut self) -> Result<(), ManifestError> {
        self.skip_hws();
        if self.peek() == Some(b'#') {
            self.skip_comment()?;
        }
        self.consume_newline_or_eof()?;
        Ok(())
    }

    fn parse_bare_key(&mut self, context: &str) -> Result<String, ManifestError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(self.err(
                ManifestErrorKind::Syntax,
                format!("expected bare identifier in {context}"),
            ));
        }
        Ok(self.src[start..self.pos].to_owned())
    }

    fn parse_header(&mut self) -> Result<SectionHeader, ManifestError> {
        debug_assert_eq!(self.peek(), Some(b'['));
        if self.bytes.get(self.pos + 1) == Some(&b'[') {
            self.pos += 2;
            self.skip_hws();
            let name = self.parse_bare_key("array-of-tables header")?;
            self.skip_hws();
            if self.peek() == Some(b'.') {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    "dotted names are not allowed in [[...]] array-of-tables headers",
                ));
            }
            if !self.rest().starts_with("]]") {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    "expected ']]' to close array-of-tables header",
                ));
            }
            self.pos += 2;
            self.finish_line()?;
            Ok(SectionHeader::ArrayOfTables(name))
        } else {
            self.pos += 1;
            self.skip_hws();
            let first = self.parse_bare_key("table header")?;
            let second = if self.peek() == Some(b'.') {
                self.pos += 1;
                Some(self.parse_bare_key("two-level table header")?)
            } else {
                None
            };
            let third = if second.is_some() && self.peek() == Some(b'.') {
                if !self.has_third_level {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "table headers may have at most two levels ([database.<name>])",
                    ));
                }
                self.pos += 1;
                let sub = self.parse_bare_key("three-level table header")?;
                if self.peek() == Some(b'.') {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "table headers may have at most three levels ([database.<name>.only])",
                    ));
                }
                Some(sub)
            } else {
                None
            };
            self.skip_hws();
            if self.peek() != Some(b']') {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    "expected ']' to close table header",
                ));
            }
            self.pos += 1;
            self.finish_line()?;
            Ok(SectionHeader::Standard {
                first,
                second,
                third,
            })
        }
    }

    fn parse_basic_string(&mut self) -> Result<String, ManifestError> {
        if self.rest().starts_with("\"\"\"") {
            return Err(self.err(
                ManifestErrorKind::Syntax,
                "multi-line strings (\"\"\") are not allowed",
            ));
        }
        if self.peek() != Some(b'"') {
            return Err(self.err(ManifestErrorKind::Syntax, "expected double-quoted string"));
        }
        self.pos += 1;

        let mut out = String::new();
        while let Some(ch) = self.rest().chars().next() {
            match ch {
                '"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                '\n' | '\r' => {
                    return Err(self.err(ManifestErrorKind::Syntax, "unterminated string literal"));
                }
                '\\' => {
                    self.pos += 1;
                    let esc = self.rest().chars().next().ok_or_else(|| {
                        self.err(
                            ManifestErrorKind::Syntax,
                            "unterminated escape sequence in string",
                        )
                    })?;
                    self.pos += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'u' => {
                            let mut code = 0u32;
                            for _ in 0..4 {
                                let digit = self.rest().chars().next().ok_or_else(|| {
                                    self.err(
                                        ManifestErrorKind::Syntax,
                                        "incomplete \\uXXXX escape sequence",
                                    )
                                })?;
                                if !digit.is_ascii_hexdigit() {
                                    return Err(self.err(
                                        ManifestErrorKind::Syntax,
                                        "invalid hex digit in \\uXXXX escape sequence",
                                    ));
                                }
                                self.pos += 1;
                                code = (code << 4) | digit.to_digit(16).unwrap();
                            }
                            let decoded = char::from_u32(code).ok_or_else(|| {
                                self.err(
                                    ManifestErrorKind::Syntax,
                                    "invalid Unicode scalar value in \\uXXXX escape sequence",
                                )
                            })?;
                            out.push(decoded);
                        }
                        _ => {
                            return Err(self.err(
                                ManifestErrorKind::Syntax,
                                format!(
                                    "unsupported escape sequence '\\{esc}' (only \\\", \\\\, \\n, \\t, \\uXXXX are allowed)"
                                ),
                            ));
                        }
                    }
                }
                c if c.is_control() && c != '\t' => {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "raw control character is not allowed inside a string",
                    ));
                }
                c => {
                    self.pos += c.len_utf8();
                    out.push(c);
                }
            }
        }
        Err(self.err(ManifestErrorKind::Syntax, "unterminated string literal"))
    }

    fn parse_string_array(&mut self) -> Result<Vec<Spanned<String>>, ManifestError> {
        debug_assert_eq!(self.peek(), Some(b'['));
        self.pos += 1;
        let mut items = Vec::new();
        let mut expect_item_or_end = true;

        loop {
            loop {
                self.skip_hws();
                match self.peek() {
                    Some(b'#') => {
                        self.skip_comment()?;
                        self.consume_newline_or_eof()?;
                    }
                    Some(b'\n' | b'\r') => {
                        self.consume_newline_or_eof()?;
                    }
                    _ => break,
                }
            }

            match self.peek() {
                None => {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "unterminated string array (missing ']')",
                    ));
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(items);
                }
                Some(b',') => {
                    if expect_item_or_end {
                        return Err(
                            self.err(ManifestErrorKind::Syntax, "unexpected ',' in string array")
                        );
                    }
                    self.pos += 1;
                    expect_item_or_end = true;
                }
                Some(b'"') => {
                    if !expect_item_or_end {
                        return Err(self.err(
                            ManifestErrorKind::Syntax,
                            "expected ',' or ']' after array element",
                        ));
                    }
                    let elem_line = self.line;
                    let s = self.parse_basic_string()?;
                    items.push(Spanned {
                        value: s,
                        line: elem_line,
                    });
                    expect_item_or_end = false;
                }
                Some(b'\'') => {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "literal and multi-line strings (') are not allowed",
                    ));
                }
                Some(b'{') => {
                    return Err(
                        self.err(ManifestErrorKind::Syntax, "inline tables are not allowed")
                    );
                }
                Some(b'[') => {
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "nested arrays are not allowed (arrays may only contain strings)",
                    ));
                }
                Some(_) => {
                    if !expect_item_or_end {
                        return Err(self.err(
                            ManifestErrorKind::Syntax,
                            "expected ',' or ']' after array element",
                        ));
                    }
                    return Err(self.err(
                        ManifestErrorKind::Syntax,
                        "arrays may only contain double-quoted strings",
                    ));
                }
            }
        }
    }

    fn parse_number_or_word(&mut self) -> Result<TomlValue, ManifestError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'#') {
                break;
            }
            self.pos += 1;
        }
        let token = &self.src[start..self.pos];
        if token == "true" {
            return Ok(TomlValue::Bool(true));
        }
        if token == "false" {
            return Ok(TomlValue::Bool(false));
        }
        if token.starts_with('-') || token.starts_with('+') {
            return Err(self.err(
                ManifestErrorKind::Syntax,
                format!("signed or negative numbers are not allowed: {token:?}"),
            ));
        }
        if token.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            if token.starts_with("0x")
                || token.starts_with("0X")
                || token.starts_with("0o")
                || token.starts_with("0O")
                || token.starts_with("0b")
                || token.starts_with("0B")
            {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    format!("only decimal whole numbers are allowed: {token:?}"),
                ));
            }
            if token.contains(':')
                || token.contains('T')
                || token.contains('Z')
                || (token.contains('-') && !token.contains('e') && !token.contains('E'))
            {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    format!("dates and times are not allowed: {token:?}"),
                ));
            }
            if token.contains('.') || token.contains('e') || token.contains('E') {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    format!("floating-point numbers are not allowed: {token:?}"),
                ));
            }
            if !token.bytes().all(|b| b.is_ascii_digit()) {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    format!("invalid whole number: {token:?}"),
                ));
            }
            if token.len() > 1 && token.starts_with('0') {
                return Err(self.err(
                    ManifestErrorKind::Syntax,
                    format!("leading zeros are not allowed in whole numbers: {token:?}"),
                ));
            }
            let n = token.parse::<u64>().map_err(|_| {
                self.err(
                    ManifestErrorKind::Syntax,
                    format!("whole number overflows u64: {token:?}"),
                )
            })?;
            return Ok(TomlValue::Int(n));
        }
        Err(self.err(
            ManifestErrorKind::Syntax,
            format!("unsupported value: {token:?}"),
        ))
    }

    fn parse_value(&mut self) -> Result<TomlValue, ManifestError> {
        match self.peek() {
            None | Some(b'\n' | b'\r' | b'#') => {
                Err(self.err(ManifestErrorKind::Syntax, "expected value after '='"))
            }
            Some(b'"') => self.parse_basic_string().map(TomlValue::Str),
            Some(b'\'') => Err(self.err(
                ManifestErrorKind::Syntax,
                "literal and multi-line strings (') are not allowed",
            )),
            Some(b'{') => Err(self.err(ManifestErrorKind::Syntax, "inline tables are not allowed")),
            Some(b'[') => self.parse_string_array().map(TomlValue::StrArray),
            Some(_) => self.parse_number_or_word(),
        }
    }

    fn parse_doc(mut self) -> Result<TomlDoc, ManifestError> {
        let mut sections: Vec<TomlSection> = Vec::new();
        let mut seen_standard: HashSet<String> = HashSet::new();

        while self.pos < self.bytes.len() {
            self.skip_hws();
            match self.peek() {
                None => break,
                Some(b'\n' | b'\r') => {
                    self.consume_newline_or_eof()?;
                }
                Some(b'#') => {
                    self.skip_comment()?;
                    self.consume_newline_or_eof()?;
                }
                Some(b'[') => {
                    let header_line = self.line;
                    let header = self.parse_header()?;
                    if let SectionHeader::Standard {
                        first,
                        second,
                        third,
                    } = &header
                    {
                        let parts = [Some(first), second.as_ref(), third.as_ref()];
                        let parts: Vec<_> =
                            parts.into_iter().flatten().map(String::as_str).collect();
                        // No part contains a dot.
                        let display = parts.join(".");
                        let text = format!("duplicate table header [{display}]");
                        if !seen_standard.insert(display) {
                            return Err(ManifestError::new(
                                header_line,
                                ManifestErrorKind::DuplicateTable,
                                text,
                            ));
                        }
                    }
                    sections.push(TomlSection {
                        header,
                        line: header_line,
                        entries: HashMap::new(),
                    });
                }
                Some(start) => {
                    let key_line = self.line;
                    let in_reasons = sections.last().is_some_and(|sec| sec.header.is_reasons());
                    let key = match start {
                        b'"' if in_reasons => self.parse_basic_string()?,
                        b'"' | b'\'' => {
                            return Err(
                                self.err(ManifestErrorKind::Syntax, "quoted keys are not allowed")
                            );
                        }
                        _ => self.parse_bare_key("key-value entry")?,
                    };
                    self.skip_hws();
                    if self.peek() == Some(b'.') {
                        return Err(ManifestError::new(
                            key_line,
                            ManifestErrorKind::Syntax,
                            "dotted keys are not allowed",
                        ));
                    }
                    if self.peek() != Some(b'=') {
                        return Err(ManifestError::new(
                            key_line,
                            ManifestErrorKind::Syntax,
                            format!("expected '=' after key '{key}'"),
                        ));
                    }
                    self.pos += 1;
                    self.skip_hws();
                    let val = self.parse_value()?;
                    self.finish_line()?;

                    let Some(current) = sections.last_mut() else {
                        return Err(ManifestError::new(
                            key_line,
                            ManifestErrorKind::Syntax,
                            format!("key '{key}' appears before any section header"),
                        ));
                    };
                    if current.entries.contains_key(&key) {
                        return Err(ManifestError::new(
                            key_line,
                            ManifestErrorKind::DuplicateKey,
                            format!("duplicate key '{key}'"),
                        ));
                    }
                    current.entries.insert(
                        key,
                        Spanned {
                            value: val,
                            line: key_line,
                        },
                    );
                }
            }
        }

        Ok(TomlDoc { sections })
    }
}

pub(crate) fn parse_toml_subset(
    text: &str,
    has_third_level: bool,
) -> Result<TomlDoc, ManifestError> {
    TomlParser::new(text, has_third_level).parse_doc()
}

// ============================================================================
// Section mapping and semantic validation
// ============================================================================

fn build_manifest(doc: TomlDoc) -> Result<Manifest, ManifestError> {
    let mut app_section: Option<TomlSection> = None;
    let mut db_sections: Vec<(String, TomlSection)> = Vec::new();
    let mut provides_sections: Vec<TomlSection> = Vec::new();
    let mut wants_sections: Vec<TomlSection> = Vec::new();
    let mut rights_section: Option<TomlSection> = None;
    let mut outside_sections: Vec<TomlSection> = Vec::new();
    let mut reasons_section: Option<TomlSection> = None;

    for sec in doc.sections {
        match &sec.header {
            SectionHeader::Standard { first, second, .. } => {
                match (first.as_str(), second.as_deref()) {
                    ("app", None) => app_section = Some(sec),
                    ("rights", None) => rights_section = Some(sec),
                    (REASONS, None) => reasons_section = Some(sec),
                    ("database", Some(name)) => {
                        validate_db_name(name, sec.line)?;
                        db_sections.push((name.to_owned(), sec));
                    }
                    ("database", None) => {
                        return Err(ManifestError::new(
                            sec.line,
                            ManifestErrorKind::UnknownSection,
                            "[database] requires a database name: [database.<name>]",
                        ));
                    }
                    ("provides" | "wants" | "outside", None) => {
                        return Err(ManifestError::new(
                            sec.line,
                            ManifestErrorKind::UnknownSection,
                            format!(
                                "section '[{first}]' must use array-of-tables syntax '[[{first}]]'"
                            ),
                        ));
                    }
                    (_, Some(sub)) => {
                        return Err(ManifestError::new(
                            sec.line,
                            ManifestErrorKind::UnknownSection,
                            format!("unknown section [{first}.{sub}]"),
                        ));
                    }
                    (_, None) => {
                        return Err(ManifestError::new(
                            sec.line,
                            ManifestErrorKind::UnknownSection,
                            format!("unknown section [{first}]"),
                        ));
                    }
                }
            }
            SectionHeader::ArrayOfTables(name) => match name.as_str() {
                "provides" => provides_sections.push(sec),
                "wants" => wants_sections.push(sec),
                "outside" => outside_sections.push(sec),
                "app" | "rights" | REASONS => {
                    return Err(ManifestError::new(
                        sec.line,
                        ManifestErrorKind::UnknownSection,
                        format!("section '[[{name}]]' must use table syntax '[{name}]'"),
                    ));
                }
                _ => {
                    return Err(ManifestError::new(
                        sec.line,
                        ManifestErrorKind::UnknownSection,
                        format!("unknown array-of-tables section [[{name}]]"),
                    ));
                }
            },
        }
    }

    let Some(app_sec) = app_section else {
        return Err(ManifestError::new(
            1,
            ManifestErrorKind::MissingSection,
            "missing required [app] section",
        ));
    };
    let app = parse_app_section(app_sec)?;

    let mut databases = Vec::with_capacity(db_sections.len());
    let mut defining_count = 0usize;
    let mut seen_targets: HashSet<DatabaseRef> = HashSet::new();
    for (db_name, sec) in db_sections {
        let sec_line = sec.line;
        let db = parse_database_section(&app, db_name, sec)?;
        if matches!(db.source, DatabaseSource::Defines { .. }) {
            defining_count += 1;
            if defining_count > 1 {
                return Err(ManifestError::new(
                    sec_line,
                    ManifestErrorKind::MultipleDefiningDatabases,
                    "a package may define at most one database",
                ));
            }
        }
        if !seen_targets.insert(db.target.clone()) {
            return Err(ManifestError::new(
                sec_line,
                ManifestErrorKind::DuplicateDatabaseTarget,
                format!("duplicate database target '{}'", db.target),
            ));
        }
        databases.push(db);
    }

    let provides = parse_interface_sections(provides_sections, "provides")?;
    let wants = parse_interface_sections(wants_sections, "wants")?;
    let rights = match rights_section {
        Some(sec) => parse_rights_section(sec)?,
        None => RightsDecl::default(),
    };
    let outside = parse_outside_sections(outside_sections)?;
    let mut reasons = Vec::new();
    for reason in reasons_section.map_or(Ok(Vec::new()), parse_reasons_section)? {
        let needs = databases
            .iter()
            .flat_map(|db| db.needs.iter().chain(&db.optional));
        let mut subjects = needs.map(DatabaseNeed::subject);
        let mut named_rights = rights.needs.iter().chain(&rights.optional);
        let Reason { need, .. } = &reason.value;
        if !subjects.any(|subject| subject == *need)
            && !named_rights.any(|right| right.as_str() == need)
        {
            return Err(ManifestError::new(
                reason.line,
                ManifestErrorKind::InvalidValue,
                format!("a reason for {need:?}, which the package does not need"),
            ));
        }
        reasons.push(reason.value);
    }

    Ok(Manifest {
        app,
        databases,
        provides,
        wants,
        rights,
        outside,
        reasons,
    })
}

/// `"delete tasks" = "Removes finished tasks when you press Clean up"`
pub(crate) fn parse_reasons_section(
    sec: TomlSection,
) -> Result<Vec<Spanned<Reason>>, ManifestError> {
    let mut reasons = Vec::new();
    for (need, Spanned { value, line }) in sec.entries {
        let wrong = |kind, text: String| Err(ManifestError::new(line, kind, text));
        let known = match need.split_once(' ') {
            Some((verb, table)) => {
                matches!(verb, "read" | "insert" | "update" | "delete")
                    && validate_sql_ident(table, "table", line).is_ok()
                    || need == "own queries"
            }
            None => Right::parse(&need).is_some(),
        };
        if !known {
            return wrong(
                ManifestErrorKind::UnknownKey,
                format!(
                    "{need:?} is no need. Use a verb with a table, such as \"delete tasks\", or a \
                     right, such as \"notifications\""
                ),
            );
        }
        let TomlValue::Str(text) = value else {
            return wrong(
                ManifestErrorKind::TypeMismatch,
                format!("the reason for {need:?} must be a string"),
            );
        };
        let count = text.chars().count();
        let is_plain = |ch: char| !ch.is_control() && !is_bidi_or_format_char(ch);
        if !(1..=MAX_REASON_CHARS).contains(&count)
            || !text.chars().all(is_plain)
            || text.trim() != text
        {
            return wrong(
                ManifestErrorKind::InvalidValue,
                format!(
                    "the reason for {need:?} must be one line of 1 to {MAX_REASON_CHARS} \
                     characters, without spaces around it"
                ),
            );
        }
        let value = Reason { need, text };
        reasons.push(Spanned { value, line });
    }
    reasons.sort_by_key(|reason| reason.line);
    Ok(reasons)
}

pub(crate) fn check_allowed_keys(
    sec: &TomlSection,
    section_label: &str,
    allowed: &[&str],
) -> Result<(), ManifestError> {
    if let Some((k, spanned)) = sec
        .entries
        .iter()
        .filter(|(k, _)| !allowed.contains(&k.as_str()))
        .min_by_key(|(_, v)| v.line)
    {
        return Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::UnknownKey,
            format!("unknown key '{k}' in {section_label}"),
        ));
    }
    Ok(())
}

pub(crate) fn take_req_str<'a>(
    sec: &'a TomlSection,
    section_label: &str,
    key: &str,
) -> Result<(&'a str, usize), ManifestError> {
    let Some(spanned) = sec.entries.get(key) else {
        return Err(ManifestError::new(
            sec.line,
            ManifestErrorKind::MissingKey,
            format!("missing required key '{key}' in {section_label}"),
        ));
    };
    match &spanned.value {
        TomlValue::Str(s) => Ok((s.as_str(), spanned.line)),
        _ => Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::TypeMismatch,
            format!("key '{key}' in {section_label} must be a string"),
        )),
    }
}

pub(crate) fn take_opt_str<'a>(
    sec: &'a TomlSection,
    section_label: &str,
    key: &str,
) -> Result<Option<(&'a str, usize)>, ManifestError> {
    let Some(spanned) = sec.entries.get(key) else {
        return Ok(None);
    };
    match &spanned.value {
        TomlValue::Str(s) => Ok(Some((s.as_str(), spanned.line))),
        _ => Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::TypeMismatch,
            format!("key '{key}' in {section_label} must be a string"),
        )),
    }
}

pub(crate) fn take_req_int(
    sec: &TomlSection,
    section_label: &str,
    key: &str,
) -> Result<(u64, usize), ManifestError> {
    let Some(spanned) = sec.entries.get(key) else {
        return Err(ManifestError::new(
            sec.line,
            ManifestErrorKind::MissingKey,
            format!("missing required key '{key}' in {section_label}"),
        ));
    };
    match spanned.value {
        TomlValue::Int(n) => Ok((n, spanned.line)),
        _ => Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::TypeMismatch,
            format!("key '{key}' in {section_label} must be a whole number"),
        )),
    }
}

fn take_opt_bool(sec: &TomlSection, section_label: &str, key: &str) -> Result<bool, ManifestError> {
    let Some(spanned) = sec.entries.get(key) else {
        return Ok(false);
    };
    match spanned.value {
        TomlValue::Bool(b) => Ok(b),
        _ => Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::TypeMismatch,
            format!("key '{key}' in {section_label} must be a boolean"),
        )),
    }
}

fn take_opt_str_array<'a>(
    sec: &'a TomlSection,
    section_label: &str,
    key: &str,
) -> Result<&'a [Spanned<String>], ManifestError> {
    let Some(spanned) = sec.entries.get(key) else {
        return Ok(&[]);
    };
    match &spanned.value {
        TomlValue::StrArray(items) => Ok(items.as_slice()),
        _ => Err(ManifestError::new(
            spanned.line,
            ManifestErrorKind::TypeMismatch,
            format!("key '{key}' in {section_label} must be an array of strings"),
        )),
    }
}

fn parse_app_section(sec: TomlSection) -> Result<AppMeta, ManifestError> {
    check_allowed_keys(&sec, "[app]", &["name", "publisher", "version", "runtime"])?;

    let (name, name_line) = take_req_str(&sec, "[app]", "name")?;
    validate_app_name(name, name_line)?;

    let (pub_str, pub_line) = take_req_str(&sec, "[app]", "publisher")?;
    let publisher = parse_publisher_key(pub_str)
        .map_err(|msg| ManifestError::new(pub_line, ManifestErrorKind::InvalidValue, msg))?;

    let (version, ver_line) = take_req_int(&sec, "[app]", "version")?;
    if version < 1 {
        return Err(ManifestError::new(
            ver_line,
            ManifestErrorKind::InvalidValue,
            "[app].version must be at least 1",
        ));
    }

    let (runtime, rt_line) = take_req_int(&sec, "[app]", "runtime")?;
    if runtime != SUPPORTED_RUNTIME_VERSION {
        return Err(ManifestError::new(
            rt_line,
            ManifestErrorKind::InvalidValue,
            format!(
                "unsupported [app].runtime version {runtime} (must be {SUPPORTED_RUNTIME_VERSION})"
            ),
        ));
    }

    Ok(AppMeta {
        name: name.to_owned(),
        publisher,
        version,
        runtime,
    })
}

fn parse_database_section(
    app: &AppMeta,
    db_name: String,
    sec: TomlSection,
) -> Result<DatabaseDecl, ManifestError> {
    let label = format!("[database.{db_name}]");
    check_allowed_keys(&sec, &label, &["defines", "uses", "needs", "optional"])?;

    let defines = take_opt_str(&sec, &label, "defines")?;
    let uses = take_opt_str(&sec, &label, "uses")?;

    let (source, target) = match (defines, uses) {
        (Some(_), Some((_, uses_line))) => {
            return Err(ManifestError::new(
                uses_line,
                ManifestErrorKind::InvalidValue,
                format!("{label} cannot set both 'defines' and 'uses'"),
            ));
        }
        (None, None) => {
            return Err(ManifestError::new(
                sec.line,
                ManifestErrorKind::MissingKey,
                format!("{label} must set exactly one of 'defines' or 'uses'"),
            ));
        }
        (Some((schema_path, def_line)), None) => {
            if schema_path != SCHEMA_PATH {
                return Err(ManifestError::new(
                    def_line,
                    ManifestErrorKind::InvalidValue,
                    format!("{label}.defines must be \"{SCHEMA_PATH}\", got {schema_path:?}"),
                ));
            }
            let target = DatabaseRef {
                publisher: app.publisher,
                app_name: app.name.clone(),
                db_name: db_name.clone(),
            };
            (
                DatabaseSource::Defines {
                    schema_path: schema_path.to_owned(),
                },
                target,
            )
        }
        (None, Some((uses_str, uses_line))) => {
            let db_ref = parse_database_ref(uses_str, uses_line)?;
            (DatabaseSource::Uses(db_ref.clone()), db_ref)
        }
    };

    let raw_needs = take_opt_str_array(&sec, &label, "needs")?;
    let raw_optional = take_opt_str_array(&sec, &label, "optional")?;

    let mut needs = Vec::with_capacity(raw_needs.len());
    for item in raw_needs {
        needs.push((parse_database_need(&item.value, item.line)?, item.line));
    }

    let mut optional = Vec::with_capacity(raw_optional.len());
    for item in raw_optional {
        optional.push((parse_database_need(&item.value, item.line)?, item.line));
    }

    validate_database_needs(&label, &needs, &optional)?;

    Ok(DatabaseDecl {
        name: db_name,
        source,
        target,
        needs: needs.into_iter().map(|(n, _)| n).collect(),
        optional: optional.into_iter().map(|(n, _)| n).collect(),
    })
}

pub(crate) fn parse_interface_sections(
    sections: Vec<TomlSection>,
    kind: &str,
) -> Result<Vec<InterfaceDecl>, ManifestError> {
    let label = format!("[[{kind}]]");
    let mut out = Vec::with_capacity(sections.len());
    let mut seen: HashSet<String> = HashSet::new();
    for sec in sections {
        check_allowed_keys(&sec, &label, &["interface", "optional"])?;
        let (iface, line) = take_req_str(&sec, &label, "interface")?;
        validate_interface_name(iface, line)?;
        let optional = take_opt_bool(&sec, &label, "optional")?;
        if !seen.insert(iface.to_owned()) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::DuplicateKey,
                format!("duplicate interface '{iface}' in {label}"),
            ));
        }
        out.push(InterfaceDecl {
            interface: iface.to_owned(),
            optional,
        });
    }
    Ok(out)
}

pub(crate) fn parse_rights_section(sec: TomlSection) -> Result<RightsDecl, ManifestError> {
    check_allowed_keys(&sec, "[rights]", &["needs", "optional"])?;
    let raw_needs = take_opt_str_array(&sec, "[rights]", "needs")?;
    let raw_optional = take_opt_str_array(&sec, "[rights]", "optional")?;

    let mut needs = Vec::with_capacity(raw_needs.len());
    let mut seen_needs = HashSet::new();
    for item in raw_needs {
        let right = Right::parse(&item.value).ok_or_else(|| {
            ManifestError::new(
                item.line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "unknown right {:?} (expected one of \"3d\", \"notifications\", \"jit\", \"background\")",
                    item.value
                ),
            )
        })?;
        if !seen_needs.insert(right) {
            return Err(ManifestError::new(
                item.line,
                ManifestErrorKind::DuplicateKey,
                format!("duplicate right '{right}' in [rights].needs"),
            ));
        }
        needs.push(right);
    }

    let mut optional = Vec::with_capacity(raw_optional.len());
    let mut seen_optional = HashSet::new();
    for item in raw_optional {
        let right = Right::parse(&item.value).ok_or_else(|| {
            ManifestError::new(
                item.line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "unknown right {:?} (expected one of \"3d\", \"notifications\", \"jit\", \"background\")",
                    item.value
                ),
            )
        })?;
        if seen_needs.contains(&right) {
            return Err(ManifestError::new(
                item.line,
                ManifestErrorKind::DuplicateKey,
                format!(
                    "right '{right}' cannot appear in both [rights].needs and [rights].optional"
                ),
            ));
        }
        if !seen_optional.insert(right) {
            return Err(ManifestError::new(
                item.line,
                ManifestErrorKind::DuplicateKey,
                format!("duplicate right '{right}' in [rights].optional"),
            ));
        }
        optional.push(right);
    }

    Ok(RightsDecl { needs, optional })
}

pub(crate) fn parse_outside_sections(
    sections: Vec<TomlSection>,
) -> Result<Vec<OutsideDecl>, ManifestError> {
    let mut out = Vec::with_capacity(sections.len());
    let mut seen: HashSet<OutsideServer> = HashSet::new();
    for sec in sections {
        check_allowed_keys(&sec, "[[outside]]", &["server", "optional"])?;
        let (server_str, line) = take_req_str(&sec, "[[outside]]", "server")?;
        let server = parse_outside_server(server_str, line)?;
        let optional = take_opt_bool(&sec, "[[outside]]", "optional")?;
        if !seen.insert(server.clone()) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::DuplicateKey,
                format!("duplicate server '{server}' in [[outside]]"),
            ));
        }
        out.push(OutsideDecl { server, optional });
    }
    Ok(out)
}

// ============================================================================
// Field validators
// ============================================================================

/// Validate an app name (`[app].name` and `<app name>` in `uses`).
///
/// Rules: 1 to 64 printable Unicode characters; refuse `/`, control chars, non-ASCII whitespace,
/// Unicode bidi/format chars, Unicode noncharacters, and leading/trailing spaces.
pub fn validate_app_name(name: &str, line: usize) -> Result<(), ManifestError> {
    let char_count = name.chars().count();
    if char_count == 0 {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            "app name must not be empty",
        ));
    }
    if char_count > MAX_APP_NAME_CHARS {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("app name too long: {char_count} characters (max {MAX_APP_NAME_CHARS})"),
        ));
    }
    if name.starts_with(' ') || name.ends_with(' ') {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            "app name must not have leading or trailing spaces",
        ));
    }
    for ch in name.chars() {
        if ch == '/' {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                "app name must not contain '/'",
            ));
        }
        if ch.is_control() {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "app name must not contain control character U+{:04X}",
                    ch as u32
                ),
            ));
        }
        if ch.is_whitespace() && ch != ' ' {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "app name must not contain whitespace character U+{:04X}",
                    ch as u32
                ),
            ));
        }
        if is_bidi_or_format_char(ch) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "app name must not contain Unicode bidi or format character U+{:04X}",
                    ch as u32
                ),
            ));
        }
        if is_unicode_noncharacter(ch) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!(
                    "app name must not contain Unicode noncharacter U+{:04X}",
                    ch as u32
                ),
            ));
        }
    }
    Ok(())
}

/// Returns `true` for Unicode General Category `Cf` (Format) and bidirectional control characters.
fn is_bidi_or_format_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

fn is_unicode_noncharacter(ch: char) -> bool {
    let c = ch as u32;
    (0xFDD0..=0xFDEF).contains(&c) || (c & 0xFFFF) >= 0xFFFE
}

/// Validate a database name (`[database.<name>]` and `<db name>` in `uses`): 1..=64 `[a-z0-9_-]`.
pub fn validate_db_name(name: &str, line: usize) -> Result<(), ManifestError> {
    if name.is_empty() || name.len() > MAX_DB_NAME_LEN {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("database name must be 1 to {MAX_DB_NAME_LEN} ASCII characters"),
        ));
    }
    if !name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("database name {name:?} must contain only lowercase ASCII [a-z0-9_-]"),
        ));
    }
    Ok(())
}

/// Parse `"ed25519:<64 lowercase hex>/<app name>/<db name>"`.
pub fn parse_database_ref(s: &str, line: usize) -> Result<DatabaseRef, ManifestError> {
    let mut parts = s.split('/');
    let (Some(pub_part), Some(app_name), Some(db_name), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!(
                "invalid database reference {s:?} (expected \"ed25519:<hex>/<app name>/<db name>\")"
            ),
        ));
    };
    let publisher = parse_publisher_key(pub_part)
        .map_err(|msg| ManifestError::new(line, ManifestErrorKind::InvalidValue, msg))?;
    validate_app_name(app_name, line)?;
    validate_db_name(db_name, line)?;
    Ok(DatabaseRef {
        publisher,
        app_name: app_name.to_owned(),
        db_name: db_name.to_owned(),
    })
}

fn validate_interface_name(name: &str, line: usize) -> Result<(), ManifestError> {
    if name.is_empty() || name.len() > MAX_INTERFACE_NAME_LEN {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("interface name must be 1 to {MAX_INTERFACE_NAME_LEN} ASCII characters"),
        ));
    }
    for segment in name.split('.') {
        let mut bytes = segment.bytes();
        let Some(first) = bytes.next() else {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!("interface name {name:?} has an empty segment"),
            ));
        };
        if !first.is_ascii_alphabetic()
            || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!("invalid interface name {name:?}"),
            ));
        }
    }
    Ok(())
}

fn parse_outside_server(s: &str, line: usize) -> Result<OutsideServer, ManifestError> {
    if s == "ask" {
        return Ok(OutsideServer::Ask);
    }
    if s.len() > MAX_SERVER_URL_LEN {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("outside server URL too long (max {MAX_SERVER_URL_LEN} bytes)"),
        ));
    }
    let Some(authority) = s.strip_prefix("https://") else {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("outside server {s:?} must be \"ask\" or an \"https://\" origin"),
        ));
    };
    if authority.is_empty()
        || authority
            .bytes()
            .any(|b| !b.is_ascii_graphic() || matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!(
                "outside server {s:?} must be an https:// origin without path, query, or userinfo"
            ),
        ));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if host.is_empty()
        || host.split('.').any(|label| {
            label.is_empty()
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidValue,
            format!("invalid host in outside server {s:?}"),
        ));
    }
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!("invalid port in outside server {s:?}"),
            ));
        }
        let port_num = p.parse::<u16>().map_err(|_| {
            ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!("port out of range in outside server {s:?}"),
            )
        })?;
        if port_num == 0 {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidValue,
                format!("port must not be 0 in outside server {s:?}"),
            ));
        }
    }
    Ok(OutsideServer::Origin(s.to_owned()))
}

// ============================================================================
// Grammar of database needs
// ============================================================================

pub(crate) fn validate_sql_ident(
    ident: &str,
    what: &str,
    line: usize,
) -> Result<(), ManifestError> {
    let bytes = ident.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_SQL_IDENT_LEN {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!("{what} name {ident:?} must be 1 to {MAX_SQL_IDENT_LEN} ASCII characters"),
        ));
    }
    let first = bytes[0];
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!("invalid {what} name {ident:?}"),
        ));
    }
    Ok(())
}

/// Parse one database need string in D4 syntax:
/// - `"own queries"`
/// - `"read <table>(<col1>, <col2>, ...)"`
/// - `"read <table>(<col1>, <col2>, ...) where <expr>"`
/// - `"insert <table>(<col1>, <col2>, ...)"`
/// - `"update <table>(<col1>, <col2>, ...)"`
/// - `"delete <table>"`
pub fn parse_database_need(raw: &str, line: usize) -> Result<DatabaseNeed, ManifestError> {
    if raw.is_empty() {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            "need entry must not be empty",
        ));
    }
    if raw.chars().any(char::is_control) {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            "need entry must not contain control characters",
        ));
    }
    if raw.chars().next().is_some_and(char::is_whitespace)
        || raw.chars().last().is_some_and(char::is_whitespace)
    {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!("need entry {raw:?} must not have leading or trailing whitespace"),
        ));
    }
    if raw == "own queries" {
        return Ok(DatabaseNeed::OwnQueries);
    }
    if raw.starts_with("own queries ") || raw.starts_with("own ") {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!("invalid need {raw:?}: \"own queries\" must appear alone"),
        ));
    }

    let Some((verb, rest)) = raw.split_once(' ') else {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!("invalid need {raw:?}: expected '<verb> <table>...' or \"own queries\""),
        ));
    };
    let rest = rest.trim_start_matches(' ');

    match verb {
        "delete" => {
            if let Some((table_part, after)) = rest.split_once(' ') {
                let after = after.trim_start_matches(' ');
                if after.starts_with("where") || after.starts_with("WHERE") {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        "only 'read' may have a 'where' clause",
                    ));
                }
                if table_part.contains('(') || after.starts_with('(') {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        "'delete' must not have a column list",
                    ));
                }
                return Err(ManifestError::new(
                    line,
                    ManifestErrorKind::InvalidNeed,
                    format!("unexpected trailing text {after:?} after 'delete {table_part}'"),
                ));
            }
            if rest.contains('(') {
                return Err(ManifestError::new(
                    line,
                    ManifestErrorKind::InvalidNeed,
                    "'delete' must not have a column list",
                ));
            }
            validate_sql_ident(rest, "table", line)?;
            Ok(DatabaseNeed::Delete {
                table: rest.to_owned(),
            })
        }
        "read" | "insert" | "update" => {
            let Some(open_paren) = rest.find('(') else {
                return Err(ManifestError::new(
                    line,
                    ManifestErrorKind::InvalidNeed,
                    format!("'{verb}' requires a non-empty column list in parentheses: {raw:?}"),
                ));
            };
            let table = &rest[..open_paren];
            validate_sql_ident(table, "table", line)?;

            let after_open = &rest[open_paren + 1..];
            let Some(close_paren) = after_open.find(')') else {
                return Err(ManifestError::new(
                    line,
                    ManifestErrorKind::InvalidNeed,
                    format!("unclosed '(' in column list: {raw:?}"),
                ));
            };
            let cols_raw = &after_open[..close_paren];
            let columns = parse_column_list(cols_raw, line)?;

            let trailing = &after_open[close_paren + 1..];
            let condition = if trailing.is_empty() {
                None
            } else {
                if !trailing.starts_with(' ') {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        format!("unexpected text after ')' in need: {raw:?}"),
                    ));
                }
                let after_space = trailing.trim_start_matches(' ');
                if verb != "read" {
                    if after_space == "where"
                        || after_space.starts_with("where ")
                        || after_space == "WHERE"
                        || after_space.starts_with("WHERE ")
                    {
                        return Err(ManifestError::new(
                            line,
                            ManifestErrorKind::InvalidNeed,
                            format!("only 'read' may have a 'where' clause (not '{verb}')"),
                        ));
                    }
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        format!("unexpected trailing text after ')' in '{verb}': {raw:?}"),
                    ));
                }

                if after_space == "where" {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        "'where' condition must not be empty",
                    ));
                }
                let Some(cond_raw) = after_space.strip_prefix("where ") else {
                    if after_space == "WHERE" || after_space.starts_with("WHERE ") {
                        return Err(ManifestError::new(
                            line,
                            ManifestErrorKind::InvalidNeed,
                            "'where' keyword must be lowercase",
                        ));
                    }
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        format!("expected 'where <expr>' after column list, got {after_space:?}"),
                    ));
                };
                let cond = cond_raw.trim_start_matches(' ');
                if cond.trim().is_empty() {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        "'where' condition must not be empty",
                    ));
                }
                if cond.len() > MAX_CONDITION_BYTES {
                    return Err(ManifestError::new(
                        line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'where' condition too long: {} bytes (max {MAX_CONDITION_BYTES})",
                            cond.len()
                        ),
                    ));
                }
                Some(cond.to_owned())
            };

            match verb {
                "read" => Ok(DatabaseNeed::Read {
                    table: table.to_owned(),
                    columns,
                    condition,
                }),
                "insert" => Ok(DatabaseNeed::Insert {
                    table: table.to_owned(),
                    columns,
                }),
                "update" => Ok(DatabaseNeed::Update {
                    table: table.to_owned(),
                    columns,
                }),
                _ => unreachable!(),
            }
        }
        other => Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            format!(
                "unknown need verb {other:?} (expected lowercase \"read\", \"insert\", \"update\", \"delete\", or \"own queries\")"
            ),
        )),
    }
}

fn parse_column_list(cols_raw: &str, line: usize) -> Result<Vec<String>, ManifestError> {
    let trimmed = cols_raw.trim_matches(' ');
    if trimmed.is_empty() {
        return Err(ManifestError::new(
            line,
            ManifestErrorKind::InvalidNeed,
            "column list must not be empty",
        ));
    }
    let mut cols = Vec::new();
    let mut seen = HashSet::new();
    for raw_part in cols_raw.split(',') {
        let col = raw_part.trim_matches(' ');
        if col.is_empty() {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidNeed,
                "empty column name in column list",
            ));
        }
        validate_sql_ident(col, "column", line)?;
        if !seen.insert(col.to_owned()) {
            return Err(ManifestError::new(
                line,
                ManifestErrorKind::InvalidNeed,
                format!("duplicate column '{col}' in column list"),
            ));
        }
        cols.push(col.to_owned());
    }
    Ok(cols)
}

#[derive(Default)]
struct NeedTableState {
    read: Option<(HashSet<String>, Option<String>, usize)>,
    insert: Option<(HashSet<String>, usize)>,
    update: Option<(HashSet<String>, usize)>,
    delete: Option<usize>,
}

fn validate_database_needs(
    label: &str,
    needs: &[(DatabaseNeed, usize)],
    optional: &[(DatabaseNeed, usize)],
) -> Result<(), ManifestError> {
    let mut need_tables: HashMap<String, NeedTableState> = HashMap::new();
    let mut need_own_queries = false;

    for (need, line) in needs {
        match need {
            DatabaseNeed::OwnQueries => {
                if need_own_queries {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("duplicate \"own queries\" in {label}.needs"),
                    ));
                }
                need_own_queries = true;
            }
            DatabaseNeed::Read {
                table,
                columns,
                condition,
            } => {
                let st = need_tables.entry(table.clone()).or_default();
                if st.read.is_some() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("duplicate 'read' for table '{table}' in {label}.needs"),
                    ));
                }
                st.read = Some((columns.iter().cloned().collect(), condition.clone(), *line));
            }
            DatabaseNeed::Insert { table, columns } => {
                let st = need_tables.entry(table.clone()).or_default();
                if st.insert.is_some() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("duplicate 'insert' for table '{table}' in {label}.needs"),
                    ));
                }
                st.insert = Some((columns.iter().cloned().collect(), *line));
            }
            DatabaseNeed::Update { table, columns } => {
                let st = need_tables.entry(table.clone()).or_default();
                if st.update.is_some() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("duplicate 'update' for table '{table}' in {label}.needs"),
                    ));
                }
                st.update = Some((columns.iter().cloned().collect(), *line));
            }
            DatabaseNeed::Delete { table } => {
                let st = need_tables.entry(table.clone()).or_default();
                if st.delete.is_some() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("duplicate 'delete' for table '{table}' in {label}.needs"),
                    ));
                }
                st.delete = Some(*line);
            }
        }
    }

    // Enforce: in `needs`, any insert/update/delete requires `read` on that table, and every
    // insert/update column must be readable.
    // Iterate in original `needs` order so the earliest offending line is always reported.
    for (need, line) in needs {
        match need {
            DatabaseNeed::Insert { table, columns } => {
                let Some((read_cols, _, _)) = need_tables.get(table).and_then(|s| s.read.as_ref())
                else {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'insert' on table '{table}' in {label}.needs requires 'read' on '{table}'"
                        ),
                    ));
                };
                for col in columns {
                    if !read_cols.contains(col) {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "'insert' column '{col}' on table '{table}' in {label}.needs is not in 'read'"
                            ),
                        ));
                    }
                }
            }
            DatabaseNeed::Update { table, columns } => {
                let Some((read_cols, _, _)) = need_tables.get(table).and_then(|s| s.read.as_ref())
                else {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'update' on table '{table}' in {label}.needs requires 'read' on '{table}'"
                        ),
                    ));
                };
                for col in columns {
                    if !read_cols.contains(col) {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "'update' column '{col}' on table '{table}' in {label}.needs is not in 'read'"
                            ),
                        ));
                    }
                }
            }
            DatabaseNeed::Delete { table } => {
                if need_tables
                    .get(table)
                    .and_then(|s| s.read.as_ref())
                    .is_none()
                {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "'delete' on table '{table}' in {label}.needs requires 'read' on '{table}'"
                        ),
                    ));
                }
            }
            DatabaseNeed::Read { .. } | DatabaseNeed::OwnQueries => {}
        }
    }

    // Validate `optional` items against `needs` and against each other.
    let mut seen_optional: HashSet<&DatabaseNeed> = HashSet::new();
    let mut opt_read_cols: HashMap<String, HashSet<String>> = HashMap::new();
    let mut opt_read_cond: HashMap<String, Option<String>> = HashMap::new();

    for (opt, line) in optional {
        if !seen_optional.insert(opt) {
            return Err(ManifestError::new(
                *line,
                ManifestErrorKind::InvalidNeed,
                format!("duplicate optional item '{opt}' in {label}.optional"),
            ));
        }
        match opt {
            DatabaseNeed::OwnQueries => {
                if need_own_queries {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("\"own queries\" is already in {label}.needs"),
                    ));
                }
            }
            DatabaseNeed::Read {
                table,
                columns,
                condition,
            } => {
                if let Some((need_cols, need_cond, _)) =
                    need_tables.get(table).and_then(|s| s.read.as_ref())
                {
                    if condition != need_cond {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "optional 'read' on table '{table}' in {label} cannot widen or change the 'where' condition from needs"
                            ),
                        ));
                    }
                    if columns.iter().all(|c| need_cols.contains(c)) {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "optional 'read' on table '{table}' in {label} adds no columns beyond needs"
                            ),
                        ));
                    }
                } else if let Some(prev_cond) = opt_read_cond.get(table) {
                    if prev_cond != condition {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "conflicting 'where' conditions on table '{table}' in {label}.optional"
                            ),
                        ));
                    }
                } else {
                    opt_read_cond.insert(table.clone(), condition.clone());
                }
                opt_read_cols
                    .entry(table.clone())
                    .or_default()
                    .extend(columns.iter().cloned());
            }
            DatabaseNeed::Insert { table, columns } => {
                if let Some((need_ins, _)) = need_tables.get(table).and_then(|s| s.insert.as_ref())
                    && columns.iter().all(|c| need_ins.contains(c))
                {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "optional 'insert' on table '{table}' in {label} adds no columns beyond needs"
                        ),
                    ));
                }
            }
            DatabaseNeed::Update { table, columns } => {
                if let Some((need_upd, _)) = need_tables.get(table).and_then(|s| s.update.as_ref())
                    && columns.iter().all(|c| need_upd.contains(c))
                {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "optional 'update' on table '{table}' in {label} adds no columns beyond needs"
                        ),
                    ));
                }
            }
            DatabaseNeed::Delete { table } => {
                if need_tables.get(table).and_then(|s| s.delete).is_some() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!("optional 'delete' on table '{table}' is already in {label}.needs"),
                    ));
                }
            }
        }
    }

    // Verify optional insert/update/delete items can actually be satisfied by `needs.read ∪ optional.read`.
    for (opt, line) in optional {
        match opt {
            DatabaseNeed::Insert { table, columns } => {
                let need_read = need_tables.get(table).and_then(|s| s.read.as_ref());
                let opt_read = opt_read_cols.get(table);
                if need_read.is_none() && opt_read.is_none() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "optional 'insert' on table '{table}' in {label} requires 'read' on '{table}'"
                        ),
                    ));
                }
                for col in columns {
                    let readable = need_read.is_some_and(|(r, _, _)| r.contains(col))
                        || opt_read.is_some_and(|r| r.contains(col));
                    if !readable {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "optional 'insert' column '{col}' on table '{table}' in {label} is not in 'read'"
                            ),
                        ));
                    }
                }
            }
            DatabaseNeed::Update { table, columns } => {
                let need_read = need_tables.get(table).and_then(|s| s.read.as_ref());
                let opt_read = opt_read_cols.get(table);
                if need_read.is_none() && opt_read.is_none() {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "optional 'update' on table '{table}' in {label} requires 'read' on '{table}'"
                        ),
                    ));
                }
                for col in columns {
                    let readable = need_read.is_some_and(|(r, _, _)| r.contains(col))
                        || opt_read.is_some_and(|r| r.contains(col));
                    if !readable {
                        return Err(ManifestError::new(
                            *line,
                            ManifestErrorKind::InvalidNeed,
                            format!(
                                "optional 'update' column '{col}' on table '{table}' in {label} is not in 'read'"
                            ),
                        ));
                    }
                }
            }
            DatabaseNeed::Delete { table } => {
                let has_read = need_tables
                    .get(table)
                    .and_then(|s| s.read.as_ref())
                    .is_some()
                    || opt_read_cols.contains_key(table);
                if !has_read {
                    return Err(ManifestError::new(
                        *line,
                        ManifestErrorKind::InvalidNeed,
                        format!(
                            "optional 'delete' on table '{table}' in {label} requires 'read' on '{table}'"
                        ),
                    ));
                }
            }
            DatabaseNeed::Read { .. } | DatabaseNeed::OwnQueries => {}
        }
    }

    Ok(())
}
