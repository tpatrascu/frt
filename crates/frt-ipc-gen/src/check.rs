//! Semantic and versioning validation of parsed IPC schemas.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::ast::{
    Field, HandleKind, InterfaceDef, Literal, Primitive, ReturnSpec, Schema, Span, TypeExpr,
    UnionCase, UnionPayload,
};

/// Maximum byte length of a fixed-size `bytes<N>` field (must fit in one 64 KiB frame payload).
pub const MAX_FIXED_BYTES: usize = 65_520;

/// Semantic validation error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckError {
    pub span: Span,
    pub message: String,
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "schema error at {}: {}", self.span, self.message)
    }
}

impl std::error::Error for CheckError {}

/// Resolved wire type (all `type` aliases expanded).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvedType {
    Primitive(Primitive),
    FixedBytes(usize),
    Handle(HandleKind),
    List(Box<ResolvedType>),
    Option(Box<ResolvedType>),
    Record(String),
    Union(String),
}

/// Validated field with resolved type and boxing hint.
#[derive(Debug, Clone, PartialEq)]
pub struct CheckedField {
    pub name: String,
    pub ty: ResolvedType,
    pub default: Option<Literal>,
    pub since: u16,
    /// True when the field (or inner `Option` value) must be wrapped in `Box<T>` for finite size.
    pub boxed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CheckedUnionPayload {
    Unit,
    Tuple { ty: ResolvedType, boxed: bool },
    Struct(Vec<CheckedField>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedUnionCase {
    pub id: u16,
    pub name: String,
    pub payload: CheckedUnionPayload,
    pub since: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedRecord {
    pub name: String,
    pub fields: Vec<CheckedField>,
    pub has_handles: bool,
    /// `min_sizes[v - 1]` = exact minimum encoded byte size at version `v` (`1..=max_version`).
    pub min_sizes: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedUnion {
    pub name: String,
    pub cases: Vec<CheckedUnionCase>,
    pub has_handles: bool,
    pub min_sizes: Vec<usize>,
    /// True if synthesized for an inline method sum return (`A | B`).
    pub inline_reply: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CheckedReturn {
    Unit,
    Single(ResolvedType),
    Stream(ResolvedType),
    Sum(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedMethod {
    pub id: u16,
    pub name: String,
    pub args: Vec<CheckedField>,
    pub ret: CheckedReturn,
    pub since: u16,
    pub args_has_handles: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedEvent {
    pub id: u16,
    pub name: String,
    pub args: Vec<CheckedField>,
    pub coalesce: bool,
    pub since: u16,
    pub args_has_handles: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CheckedInterface {
    pub name: String,
    pub version: u16,
    pub methods: Vec<CheckedMethod>,
    pub events: Vec<CheckedEvent>,
}

/// Validated, fully resolved schema ready for hashing and Rust code emission.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedSchema {
    pub max_version: u16,
    pub records: Vec<CheckedRecord>,
    pub unions: Vec<CheckedUnion>,
    pub interfaces: Vec<CheckedInterface>,
    pub record_index: HashMap<String, usize>,
    pub union_index: HashMap<String, usize>,
}

impl ValidatedSchema {
    pub fn type_has_handles(&self, ty: &ResolvedType) -> bool {
        match ty {
            ResolvedType::Primitive(_) | ResolvedType::FixedBytes(_) => false,
            ResolvedType::Handle(_) => true,
            ResolvedType::List(inner) | ResolvedType::Option(inner) => self.type_has_handles(inner),
            ResolvedType::Record(name) => self.records[self.record_index[name]].has_handles,
            ResolvedType::Union(name) => self.unions[self.union_index[name]].has_handles,
        }
    }

    pub fn type_min_size(&self, ty: &ResolvedType, version: u16) -> usize {
        let idx = usize::from(version.saturating_sub(1));
        match ty {
            ResolvedType::Primitive(p) => p.min_encoded_size(),
            ResolvedType::FixedBytes(n) => *n,
            ResolvedType::Handle(_) => 1,
            ResolvedType::List(_) => 4,
            ResolvedType::Option(_) => 1,
            ResolvedType::Record(name) => self.records[self.record_index[name]].min_sizes[idx],
            ResolvedType::Union(name) => self.unions[self.union_index[name]].min_sizes[idx],
        }
    }
}

fn err(span: Span, message: impl Into<String>) -> CheckError {
    CheckError {
        span,
        message: message.into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TopKind {
    Alias,
    Record,
    Union,
    Interface,
}

/// Validate a parsed [`Schema`] against all type, cycle, default, and versioning rules.
pub fn check(schema: &Schema) -> Result<ValidatedSchema, CheckError> {
    // 1. Check top-level name uniqueness.
    let mut top_names: HashMap<String, (TopKind, Span)> = HashMap::new();
    let mut alias_map: HashMap<String, (&TypeExpr, Span)> = HashMap::new();
    for a in &schema.aliases {
        insert_top(&mut top_names, &a.name, TopKind::Alias, a.span)?;
        alias_map.insert(a.name.clone(), (&a.ty, a.span));
    }
    for r in &schema.records {
        insert_top(&mut top_names, &r.name, TopKind::Record, r.span)?;
    }
    for u in &schema.unions {
        insert_top(&mut top_names, &u.name, TopKind::Union, u.span)?;
    }
    for i in &schema.interfaces {
        insert_top(&mut top_names, &i.name, TopKind::Interface, i.span)?;
        if i.version == 0 {
            return Err(err(
                i.span,
                format!("interface '{}' version must start at 1", i.name),
            ));
        }
    }

    // 2. Check alias graph for cycles and resolve all aliases.
    let mut resolved_aliases: HashMap<String, ResolvedType> = HashMap::new();
    for a in &schema.aliases {
        let mut visiting = HashSet::new();
        let resolved = resolve_type(&a.ty, a.span, &top_names, &alias_map, &mut visiting)?;
        resolved_aliases.insert(a.name.clone(), resolved);
    }

    let resolve = |ty: &TypeExpr, span: Span| -> Result<ResolvedType, CheckError> {
        let mut visiting = HashSet::new();
        resolve_type(ty, span, &top_names, &alias_map, &mut visiting)
    };

    // 3. Collect all records and unions (including synthesized inline sum reply unions).
    let mut records: Vec<CheckedRecord> = Vec::with_capacity(schema.records.len());
    let mut record_index: HashMap<String, usize> = HashMap::new();
    for r in &schema.records {
        let fields = check_fields(&r.fields, 1, None, &resolve)?;
        record_index.insert(r.name.clone(), records.len());
        records.push(CheckedRecord {
            name: r.name.clone(),
            fields,
            has_handles: false,
            min_sizes: Vec::new(),
        });
    }

    let mut unions: Vec<CheckedUnion> = Vec::with_capacity(schema.unions.len());
    let mut union_index: HashMap<String, usize> = HashMap::new();
    for u in &schema.unions {
        let cases = check_union_cases(&u.name, &u.cases, 1, None, u.span, &resolve)?;
        union_index.insert(u.name.clone(), unions.len());
        unions.push(CheckedUnion {
            name: u.name.clone(),
            cases,
            has_handles: false,
            min_sizes: Vec::new(),
            inline_reply: false,
        });
    }

    // 4. Validate interfaces and synthesize inline sum reply unions.
    let mut interfaces: Vec<CheckedInterface> = Vec::with_capacity(schema.interfaces.len());
    for iface in &schema.interfaces {
        let checked = check_interface(iface, &top_names, &resolve, &mut unions, &mut union_index)?;
        interfaces.push(checked);
    }

    // 5. Enforce that every record/union referenced by an interface has all @since <= iface.version.
    for iface in &interfaces {
        let mut seen_types = HashSet::new();
        for m in &iface.methods {
            for arg in &m.args {
                check_type_versions(
                    &arg.ty,
                    iface.version,
                    &iface.name,
                    &records,
                    &record_index,
                    &unions,
                    &union_index,
                    &mut seen_types,
                    schema,
                )?;
            }
            match &m.ret {
                CheckedReturn::Unit => {}
                CheckedReturn::Single(ty) | CheckedReturn::Stream(ty) => {
                    check_type_versions(
                        ty,
                        iface.version,
                        &iface.name,
                        &records,
                        &record_index,
                        &unions,
                        &union_index,
                        &mut seen_types,
                        schema,
                    )?;
                }
                CheckedReturn::Sum(name) => {
                    check_type_versions(
                        &ResolvedType::Union(name.clone()),
                        iface.version,
                        &iface.name,
                        &records,
                        &record_index,
                        &unions,
                        &union_index,
                        &mut seen_types,
                        schema,
                    )?;
                }
            }
        }
        for e in &iface.events {
            for arg in &e.args {
                check_type_versions(
                    &arg.ty,
                    iface.version,
                    &iface.name,
                    &records,
                    &record_index,
                    &unions,
                    &union_index,
                    &mut seen_types,
                    schema,
                )?;
            }
        }
    }

    let max_version = compute_max_version(&records, &unions, &interfaces);

    // 6. Check direct record cycles, mark boxed recursive fields, and verify union inhabitance.
    check_direct_record_cycles(&records, &record_index, schema)?;
    mark_recursive_boxes(&mut records, &mut unions, &record_index, &union_index);
    check_union_inhabitance(
        &records,
        &unions,
        &record_index,
        &union_index,
        max_version,
        schema,
    )?;

    // 7. Compute transitive `has_handles` via fixed point.
    compute_has_handles(&mut records, &mut unions, &record_index, &union_index);

    // Update method/event `args_has_handles` and validate `@coalesce` has no handles.
    for (iface_idx, iface) in interfaces.iter_mut().enumerate() {
        for m in &mut iface.methods {
            m.args_has_handles = m.args.iter().any(|f| {
                resolved_type_has_handles(&f.ty, &records, &record_index, &unions, &union_index)
            });
        }
        for (ev_idx, e) in iface.events.iter_mut().enumerate() {
            e.args_has_handles = e.args.iter().any(|f| {
                resolved_type_has_handles(&f.ty, &records, &record_index, &unions, &union_index)
            });
            if e.coalesce && e.args_has_handles {
                let span = schema.interfaces[iface_idx].events[ev_idx].span;
                return Err(err(
                    span,
                    format!("coalesced event '{}' cannot carry handles", e.name),
                ));
            }
        }
    }

    // 8. Compute exact `min_encoded_size` for every version `1..=max_version`.
    compute_min_sizes(
        &mut records,
        &mut unions,
        &record_index,
        &union_index,
        max_version,
    );

    Ok(ValidatedSchema {
        max_version,
        records,
        unions,
        interfaces,
        record_index,
        union_index,
    })
}

fn insert_top(
    map: &mut HashMap<String, (TopKind, Span)>,
    name: &str,
    kind: TopKind,
    span: Span,
) -> Result<(), CheckError> {
    if let Some((_, prev)) = map.insert(name.to_owned(), (kind, span)) {
        return Err(err(
            span,
            format!("duplicate top-level definition '{name}' (first defined at {prev})"),
        ));
    }
    Ok(())
}

fn resolve_type(
    ty: &TypeExpr,
    span: Span,
    top_names: &HashMap<String, (TopKind, Span)>,
    alias_map: &HashMap<String, (&TypeExpr, Span)>,
    visiting: &mut HashSet<String>,
) -> Result<ResolvedType, CheckError> {
    match ty {
        TypeExpr::Primitive(p) => Ok(ResolvedType::Primitive(*p)),
        TypeExpr::FixedBytes(n) => {
            if *n == 0 || *n > MAX_FIXED_BYTES {
                return Err(err(
                    span,
                    format!("fixed bytes length must be in 1..={MAX_FIXED_BYTES}, got {n}"),
                ));
            }
            Ok(ResolvedType::FixedBytes(*n))
        }
        TypeExpr::Handle(k) => Ok(ResolvedType::Handle(*k)),
        TypeExpr::List(inner) => Ok(ResolvedType::List(Box::new(resolve_type(
            inner, span, top_names, alias_map, visiting,
        )?))),
        TypeExpr::Option(inner) => Ok(ResolvedType::Option(Box::new(resolve_type(
            inner, span, top_names, alias_map, visiting,
        )?))),
        TypeExpr::Named(name) => match top_names.get(name) {
            Some((TopKind::Record, _)) => Ok(ResolvedType::Record(name.clone())),
            Some((TopKind::Union, _)) => Ok(ResolvedType::Union(name.clone())),
            Some((TopKind::Alias, _)) => {
                if !visiting.insert(name.clone()) {
                    return Err(err(span, format!("cyclic type alias '{name}'")));
                }
                let (target, tspan) = alias_map[name];
                let res = resolve_type(target, tspan, top_names, alias_map, visiting)?;
                visiting.remove(name);
                Ok(res)
            }
            Some((TopKind::Interface, _)) => Err(err(
                span,
                format!("interface '{name}' cannot be used as a value type (use handle<channel>)"),
            )),
            None => Err(err(span, format!("unknown type '{name}'"))),
        },
    }
}

fn check_fields(
    fields: &[Field],
    base_since: u16,
    max_version: Option<u16>,
    resolve: &impl Fn(&TypeExpr, Span) -> Result<ResolvedType, CheckError>,
) -> Result<Vec<CheckedField>, CheckError> {
    let mut names = HashSet::new();
    let mut prev_since = base_since;
    let mut out = Vec::with_capacity(fields.len());
    for f in fields {
        if !names.insert(f.name.as_str()) {
            return Err(err(f.span, format!("duplicate field '{}'", f.name)));
        }
        let field_since = f.since.unwrap_or(base_since);
        if field_since == 0 {
            return Err(err(
                f.span,
                format!("field '{}' @since must be >= 1", f.name),
            ));
        }
        if field_since < base_since {
            return Err(err(
                f.span,
                format!(
                    "field '{}' @since {} cannot precede enclosing @since {base_since}",
                    f.name, field_since
                ),
            ));
        }
        if field_since < prev_since {
            return Err(err(
                f.span,
                format!(
                    "field '{}' @since {} must be monotonic (previous was @since {prev_since})",
                    f.name, field_since
                ),
            ));
        }
        if let Some(max_v) = max_version
            && field_since > max_v
        {
            return Err(err(
                f.span,
                format!(
                    "field '{}' @since {} exceeds interface version {max_v}",
                    f.name, field_since
                ),
            ));
        }
        prev_since = field_since;

        let ty = resolve(&f.ty, f.span)?;
        if let Some(lit) = &f.default {
            check_default_literal(&ty, lit, f.span, &f.name)?;
        }
        if field_since > base_since && !matches!(ty, ResolvedType::Option(_)) && f.default.is_none()
        {
            return Err(err(
                f.span,
                format!(
                    "evolved field '{}' (@since {}) must be optional (T?) or specify a default",
                    f.name, field_since
                ),
            ));
        }
        out.push(CheckedField {
            name: f.name.clone(),
            ty,
            default: f.default.clone(),
            since: field_since,
            boxed: false,
        });
    }
    Ok(out)
}

fn check_default_literal(
    ty: &ResolvedType,
    lit: &Literal,
    span: Span,
    field_name: &str,
) -> Result<(), CheckError> {
    let ok = match (ty, lit) {
        (ResolvedType::Primitive(Primitive::Bool), Literal::Bool(_)) => true,
        (ResolvedType::Primitive(Primitive::U8), Literal::Int(v)) => {
            (0..=i128::from(u8::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::U16), Literal::Int(v)) => {
            (0..=i128::from(u16::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::U32), Literal::Int(v)) => {
            (0..=i128::from(u32::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::U64), Literal::Int(v)) => {
            (0..=i128::from(u64::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::I32), Literal::Int(v)) => {
            (i128::from(i32::MIN)..=i128::from(i32::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::I64), Literal::Int(v)) => {
            (i128::from(i64::MIN)..=i128::from(i64::MAX)).contains(v)
        }
        (ResolvedType::Primitive(Primitive::F32 | Primitive::F64), Literal::Float(v)) => {
            v.is_finite()
        }
        (ResolvedType::Primitive(Primitive::F32 | Primitive::F64), Literal::Int(_)) => true,
        (ResolvedType::Primitive(Primitive::Text), Literal::Str(_)) => true,
        (ResolvedType::Primitive(Primitive::Bytes), Literal::EmptyList) => true,
        (ResolvedType::List(_), Literal::EmptyList) => true,
        (ResolvedType::Option(_), Literal::None) => true,
        _ => false,
    };
    if !ok {
        return Err(err(
            span,
            format!("default {lit:?} does not match type {ty:?} of field '{field_name}'"),
        ));
    }
    Ok(())
}

fn check_union_cases(
    union_name: &str,
    cases: &[UnionCase],
    base_since: u16,
    max_version: Option<u16>,
    span: Span,
    resolve: &impl Fn(&TypeExpr, Span) -> Result<ResolvedType, CheckError>,
) -> Result<Vec<CheckedUnionCase>, CheckError> {
    if cases.is_empty() {
        return Err(err(
            span,
            format!("union '{union_name}' must have at least one case"),
        ));
    }
    if cases.len() > usize::from(u16::MAX) {
        return Err(err(
            span,
            format!("union '{union_name}' has too many cases"),
        ));
    }
    let mut names = HashSet::new();
    let mut prev_since = base_since;
    let mut has_base_case = false;
    let mut out = Vec::with_capacity(cases.len());
    for (idx, c) in cases.iter().enumerate() {
        if !names.insert(c.name.as_str()) {
            return Err(err(
                c.span,
                format!("duplicate case '{}' in union '{union_name}'", c.name),
            ));
        }
        let case_since = c.since.unwrap_or(base_since);
        if case_since == 0 {
            return Err(err(
                c.span,
                format!("case '{}' @since must be >= 1", c.name),
            ));
        }
        if case_since < base_since {
            return Err(err(
                c.span,
                format!(
                    "case '{}' @since {} cannot precede @since {base_since}",
                    c.name, case_since
                ),
            ));
        }
        if case_since < prev_since {
            return Err(err(
                c.span,
                format!(
                    "case '{}' @since {} must be monotonic (previous was @since {prev_since})",
                    c.name, case_since
                ),
            ));
        }
        if let Some(max_v) = max_version
            && case_since > max_v
        {
            return Err(err(
                c.span,
                format!(
                    "case '{}' @since {} exceeds interface version {max_v}",
                    c.name, case_since
                ),
            ));
        }
        if case_since == base_since {
            has_base_case = true;
        }
        prev_since = case_since;
        let payload = match &c.payload {
            UnionPayload::Unit => CheckedUnionPayload::Unit,
            UnionPayload::Tuple(ty) => CheckedUnionPayload::Tuple {
                ty: resolve(ty, c.span)?,
                boxed: false,
            },
            UnionPayload::Struct(fields) => {
                CheckedUnionPayload::Struct(check_fields(fields, case_since, max_version, resolve)?)
            }
        };
        out.push(CheckedUnionCase {
            id: idx as u16,
            name: c.name.clone(),
            payload,
            since: case_since,
        });
    }
    if !has_base_case {
        return Err(err(
            span,
            format!("union '{union_name}' must have at least one case at @since {base_since}"),
        ));
    }
    Ok(out)
}

fn check_interface(
    iface: &InterfaceDef,
    top_names: &HashMap<String, (TopKind, Span)>,
    resolve: &impl Fn(&TypeExpr, Span) -> Result<ResolvedType, CheckError>,
    unions: &mut Vec<CheckedUnion>,
    union_index: &mut HashMap<String, usize>,
) -> Result<CheckedInterface, CheckError> {
    let mut member_names = HashSet::new();
    let mut prev_method_since = 1u16;
    let mut methods = Vec::with_capacity(iface.methods.len());
    for (idx, m) in iface.methods.iter().enumerate() {
        check_member_common(
            &mut member_names,
            &m.name,
            m.since,
            &mut prev_method_since,
            iface.version,
            m.span,
            "method",
        )?;
        let args = check_fields(&m.args, m.since, Some(iface.version), resolve)?;
        let ret = match &m.ret {
            ReturnSpec::Unit => CheckedReturn::Unit,
            ReturnSpec::Single(ty) => CheckedReturn::Single(resolve(ty, m.span)?),
            ReturnSpec::Stream(ty) => CheckedReturn::Stream(resolve(ty, m.span)?),
            ReturnSpec::Sum(cases) => {
                let synth_name = format!("{}{}Reply", iface.name, m.name);
                if top_names.contains_key(&synth_name) || union_index.contains_key(&synth_name) {
                    return Err(err(
                        m.span,
                        format!(
                            "synthesized reply union name '{synth_name}' collides with an existing type"
                        ),
                    ));
                }
                let checked_cases = check_union_cases(
                    &synth_name,
                    cases,
                    m.since,
                    Some(iface.version),
                    m.span,
                    resolve,
                )?;
                union_index.insert(synth_name.clone(), unions.len());
                unions.push(CheckedUnion {
                    name: synth_name.clone(),
                    cases: checked_cases,
                    has_handles: false,
                    min_sizes: Vec::new(),
                    inline_reply: true,
                });
                CheckedReturn::Sum(synth_name)
            }
        };
        methods.push(CheckedMethod {
            id: idx as u16,
            name: m.name.clone(),
            args,
            ret,
            since: m.since,
            args_has_handles: false,
        });
    }

    let mut prev_event_since = 1u16;
    let mut events = Vec::with_capacity(iface.events.len());
    for (idx, e) in iface.events.iter().enumerate() {
        check_member_common(
            &mut member_names,
            &e.name,
            e.since,
            &mut prev_event_since,
            iface.version,
            e.span,
            "event",
        )?;
        let args = check_fields(&e.args, e.since, Some(iface.version), resolve)?;
        events.push(CheckedEvent {
            id: idx as u16,
            name: e.name.clone(),
            args,
            coalesce: e.coalesce,
            since: e.since,
            args_has_handles: false,
        });
    }

    Ok(CheckedInterface {
        name: iface.name.clone(),
        version: iface.version,
        methods,
        events,
    })
}

fn check_member_common(
    names: &mut HashSet<String>,
    name: &str,
    since: u16,
    prev_since: &mut u16,
    iface_version: u16,
    span: Span,
    kind: &str,
) -> Result<(), CheckError> {
    if !names.insert(name.to_owned()) {
        return Err(err(span, format!("duplicate interface member '{name}'")));
    }
    if since == 0 {
        return Err(err(span, format!("{kind} '{name}' @since must be >= 1")));
    }
    if since < *prev_since {
        return Err(err(
            span,
            format!(
                "{kind} '{name}' @since {since} must be monotonic (previous was @since {})",
                *prev_since
            ),
        ));
    }
    if since > iface_version {
        return Err(err(
            span,
            format!("{kind} '{name}' @since {since} exceeds interface version {iface_version}"),
        ));
    }
    *prev_since = since;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_type_versions(
    ty: &ResolvedType,
    iface_version: u16,
    iface_name: &str,
    records: &[CheckedRecord],
    record_index: &HashMap<String, usize>,
    unions: &[CheckedUnion],
    union_index: &HashMap<String, usize>,
    seen: &mut HashSet<String>,
    schema: &Schema,
) -> Result<(), CheckError> {
    match ty {
        ResolvedType::Primitive(_) | ResolvedType::FixedBytes(_) | ResolvedType::Handle(_) => {
            Ok(())
        }
        ResolvedType::List(inner) | ResolvedType::Option(inner) => check_type_versions(
            inner,
            iface_version,
            iface_name,
            records,
            record_index,
            unions,
            union_index,
            seen,
            schema,
        ),
        ResolvedType::Record(name) => {
            if !seen.insert(format!("r:{name}")) {
                return Ok(());
            }
            let r = &records[record_index[name]];
            let span = record_span(schema, name);
            for f in &r.fields {
                if f.since > iface_version {
                    return Err(err(
                        span,
                        format!(
                            "record '{name}' field '{}' has @since {} exceeding version {} of interface '{iface_name}'",
                            f.name, f.since, iface_version
                        ),
                    ));
                }
                check_type_versions(
                    &f.ty,
                    iface_version,
                    iface_name,
                    records,
                    record_index,
                    unions,
                    union_index,
                    seen,
                    schema,
                )?;
            }
            Ok(())
        }
        ResolvedType::Union(name) => {
            if !seen.insert(format!("u:{name}")) {
                return Ok(());
            }
            let u = &unions[union_index[name]];
            let span = union_span(schema, name);
            for c in &u.cases {
                if c.since > iface_version {
                    return Err(err(
                        span,
                        format!(
                            "union '{name}' case '{}' has @since {} exceeding version {} of interface '{iface_name}'",
                            c.name, c.since, iface_version
                        ),
                    ));
                }
                match &c.payload {
                    CheckedUnionPayload::Unit => {}
                    CheckedUnionPayload::Tuple { ty, .. } => check_type_versions(
                        ty,
                        iface_version,
                        iface_name,
                        records,
                        record_index,
                        unions,
                        union_index,
                        seen,
                        schema,
                    )?,
                    CheckedUnionPayload::Struct(fields) => {
                        for f in fields {
                            if f.since > iface_version {
                                return Err(err(
                                    span,
                                    format!(
                                        "union '{name}::{}' field '{}' has @since {} exceeding version {} of interface '{iface_name}'",
                                        c.name, f.name, f.since, iface_version
                                    ),
                                ));
                            }
                            check_type_versions(
                                &f.ty,
                                iface_version,
                                iface_name,
                                records,
                                record_index,
                                unions,
                                union_index,
                                seen,
                                schema,
                            )?;
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

fn record_span(schema: &Schema, name: &str) -> Span {
    schema
        .records
        .iter()
        .find(|r| r.name == name)
        .map(|r| r.span)
        .unwrap_or(Span { line: 1, col: 1 })
}

fn union_span(schema: &Schema, name: &str) -> Span {
    schema
        .unions
        .iter()
        .find(|u| u.name == name)
        .map(|u| u.span)
        .unwrap_or(Span { line: 1, col: 1 })
}

fn compute_max_version(
    records: &[CheckedRecord],
    unions: &[CheckedUnion],
    interfaces: &[CheckedInterface],
) -> u16 {
    let mut max_v = 1u16;
    for r in records {
        for f in &r.fields {
            max_v = max_v.max(f.since);
        }
    }
    for u in unions {
        for c in &u.cases {
            max_v = max_v.max(c.since);
            if let CheckedUnionPayload::Struct(fields) = &c.payload {
                for f in fields {
                    max_v = max_v.max(f.since);
                }
            }
        }
    }
    for i in interfaces {
        max_v = max_v.max(i.version);
    }
    max_v
}

/// Reject direct record-to-record value cycles (`record A { b: B } record B { a: A }`).
fn check_direct_record_cycles(
    records: &[CheckedRecord],
    record_index: &HashMap<String, usize>,
    schema: &Schema,
) -> Result<(), CheckError> {
    // 0 = unvisited, 1 = visiting, 2 = done
    let mut state = vec![0u8; records.len()];
    for start in 0..records.len() {
        if state[start] == 0 {
            dfs_direct_record(start, records, record_index, &mut state, schema)?;
        }
    }
    Ok(())
}

fn dfs_direct_record(
    idx: usize,
    records: &[CheckedRecord],
    record_index: &HashMap<String, usize>,
    state: &mut [u8],
    schema: &Schema,
) -> Result<(), CheckError> {
    state[idx] = 1;
    for f in &records[idx].fields {
        if let ResolvedType::Record(target) = &f.ty {
            let next = record_index[target];
            if state[next] == 1 {
                return Err(err(
                    record_span(schema, &records[idx].name),
                    format!(
                        "direct cyclic record dependency between '{}' and '{target}' (use Option, List, or Union indirection)",
                        records[idx].name
                    ),
                ));
            }
            if state[next] == 0 {
                dfs_direct_record(next, records, record_index, state, schema)?;
            }
        }
    }
    state[idx] = 2;
    Ok(())
}

/// Mark `Option<Named>` and union payload `Named` fields as `boxed = true` whenever the target
/// can reach the enclosing type without passing through a `List` (`Vec`).
fn mark_recursive_boxes(
    records: &mut [CheckedRecord],
    unions: &mut [CheckedUnion],
    record_index: &HashMap<String, usize>,
    union_index: &HashMap<String, usize>,
) {
    // Build adjacency list for non-Vec edges over unified node space:
    // 0..records.len() => records, records.len().. => unions.
    let nr = records.len();
    let total = nr + unions.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); total];

    let collect_non_vec = |ty: &ResolvedType, out: &mut Vec<usize>| {
        fn walk(
            ty: &ResolvedType,
            nr: usize,
            record_index: &HashMap<String, usize>,
            union_index: &HashMap<String, usize>,
            out: &mut Vec<usize>,
        ) {
            match ty {
                ResolvedType::Primitive(_)
                | ResolvedType::FixedBytes(_)
                | ResolvedType::Handle(_)
                | ResolvedType::List(_) => {}
                ResolvedType::Option(inner) => walk(inner, nr, record_index, union_index, out),
                ResolvedType::Record(name) => out.push(record_index[name]),
                ResolvedType::Union(name) => out.push(nr + union_index[name]),
            }
        }
        walk(ty, nr, record_index, union_index, out);
    };

    for (i, r) in records.iter().enumerate() {
        for f in &r.fields {
            collect_non_vec(&f.ty, &mut adj[i]);
        }
    }
    for (i, u) in unions.iter().enumerate() {
        for c in &u.cases {
            match &c.payload {
                CheckedUnionPayload::Unit => {}
                CheckedUnionPayload::Tuple { ty, .. } => collect_non_vec(ty, &mut adj[nr + i]),
                CheckedUnionPayload::Struct(fields) => {
                    for f in fields {
                        collect_non_vec(&f.ty, &mut adj[nr + i]);
                    }
                }
            }
        }
    }

    let can_reach = |from: usize, target: usize| -> bool {
        let mut seen = vec![false; total];
        let mut stack = vec![from];
        while let Some(node) = stack.pop() {
            if node == target {
                return true;
            }
            if seen[node] {
                continue;
            }
            seen[node] = true;
            for &next in &adj[node] {
                if !seen[next] {
                    stack.push(next);
                }
            }
        }
        false
    };

    let target_reaches = |ty: &ResolvedType, owner: usize| -> bool {
        let mut targets = Vec::new();
        collect_non_vec(ty, &mut targets);
        targets.into_iter().any(|t| can_reach(t, owner))
    };

    for (i, r) in records.iter_mut().enumerate() {
        for f in &mut r.fields {
            if matches!(f.ty, ResolvedType::Option(_)) && target_reaches(&f.ty, i) {
                f.boxed = true;
            }
        }
    }
    for (i, u) in unions.iter_mut().enumerate() {
        let owner = nr + i;
        for c in &mut u.cases {
            match &mut c.payload {
                CheckedUnionPayload::Unit => {}
                CheckedUnionPayload::Tuple { ty, boxed } => {
                    if !matches!(ty, ResolvedType::List(_)) && target_reaches(ty, owner) {
                        *boxed = true;
                    }
                }
                CheckedUnionPayload::Struct(fields) => {
                    for f in fields {
                        if !matches!(f.ty, ResolvedType::List(_)) && target_reaches(&f.ty, owner) {
                            f.boxed = true;
                        }
                    }
                }
            }
        }
    }
}

/// Verify every union is inhabited (has at least one finite-depth value) at every active version.
fn check_union_inhabitance(
    records: &[CheckedRecord],
    unions: &[CheckedUnion],
    record_index: &HashMap<String, usize>,
    union_index: &HashMap<String, usize>,
    max_version: u16,
    schema: &Schema,
) -> Result<(), CheckError> {
    for v in 1..=max_version {
        let mut rec_ok = vec![false; records.len()];
        let mut uni_ok = vec![false; unions.len()];
        let ty_ok = |ty: &ResolvedType, rec_ok: &[bool], uni_ok: &[bool]| -> bool {
            match ty {
                ResolvedType::Primitive(_)
                | ResolvedType::FixedBytes(_)
                | ResolvedType::Handle(_)
                | ResolvedType::List(_)
                | ResolvedType::Option(_) => true,
                ResolvedType::Record(name) => rec_ok[record_index[name]],
                ResolvedType::Union(name) => uni_ok[union_index[name]],
            }
        };
        let mut changed = true;
        while changed {
            changed = false;
            for (i, r) in records.iter().enumerate() {
                if !rec_ok[i]
                    && r.fields
                        .iter()
                        .filter(|f| f.since <= v)
                        .all(|f| ty_ok(&f.ty, &rec_ok, &uni_ok))
                {
                    rec_ok[i] = true;
                    changed = true;
                }
            }
            for (i, u) in unions.iter().enumerate() {
                if !uni_ok[i] {
                    let active_cases: Vec<_> = u.cases.iter().filter(|c| c.since <= v).collect();
                    if active_cases.is_empty() {
                        // Inline reply union for a method with @since > v is not active at v.
                        uni_ok[i] = u.inline_reply;
                        if uni_ok[i] {
                            changed = true;
                        }
                        continue;
                    }
                    let any_ok = active_cases.into_iter().any(|c| match &c.payload {
                        CheckedUnionPayload::Unit => true,
                        CheckedUnionPayload::Tuple { ty, .. } => ty_ok(ty, &rec_ok, &uni_ok),
                        CheckedUnionPayload::Struct(fields) => fields
                            .iter()
                            .filter(|f| f.since <= v)
                            .all(|f| ty_ok(&f.ty, &rec_ok, &uni_ok)),
                    });
                    if any_ok {
                        uni_ok[i] = true;
                        changed = true;
                    }
                }
            }
        }
        for (i, u) in unions.iter().enumerate() {
            if !uni_ok[i] {
                return Err(err(
                    union_span(schema, &u.name),
                    format!(
                        "union '{}' has no finite non-recursive case at version {v}",
                        u.name
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn resolved_type_has_handles(
    ty: &ResolvedType,
    records: &[CheckedRecord],
    record_index: &HashMap<String, usize>,
    unions: &[CheckedUnion],
    union_index: &HashMap<String, usize>,
) -> bool {
    match ty {
        ResolvedType::Primitive(_) | ResolvedType::FixedBytes(_) => false,
        ResolvedType::Handle(_) => true,
        ResolvedType::List(inner) | ResolvedType::Option(inner) => {
            resolved_type_has_handles(inner, records, record_index, unions, union_index)
        }
        ResolvedType::Record(name) => records[record_index[name]].has_handles,
        ResolvedType::Union(name) => unions[union_index[name]].has_handles,
    }
}

fn compute_has_handles(
    records: &mut [CheckedRecord],
    unions: &mut [CheckedUnion],
    record_index: &HashMap<String, usize>,
    union_index: &HashMap<String, usize>,
) {
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..records.len() {
            if records[i].has_handles {
                continue;
            }
            if records[i].fields.iter().any(|f| {
                resolved_type_has_handles(&f.ty, records, record_index, unions, union_index)
            }) {
                records[i].has_handles = true;
                changed = true;
            }
        }
        for i in 0..unions.len() {
            if unions[i].has_handles {
                continue;
            }
            let any = unions[i].cases.iter().any(|c| match &c.payload {
                CheckedUnionPayload::Unit => false,
                CheckedUnionPayload::Tuple { ty, .. } => {
                    resolved_type_has_handles(ty, records, record_index, unions, union_index)
                }
                CheckedUnionPayload::Struct(fields) => fields.iter().any(|f| {
                    resolved_type_has_handles(&f.ty, records, record_index, unions, union_index)
                }),
            });
            if any {
                unions[i].has_handles = true;
                changed = true;
            }
        }
    }
}

fn compute_min_sizes(
    records: &mut [CheckedRecord],
    unions: &mut [CheckedUnion],
    record_index: &HashMap<String, usize>,
    union_index: &HashMap<String, usize>,
    max_version: u16,
) {
    for r in records.iter_mut() {
        r.min_sizes = vec![usize::MAX; usize::from(max_version)];
    }
    for u in unions.iter_mut() {
        u.min_sizes = vec![usize::MAX; usize::from(max_version)];
    }

    for v in 1..=max_version {
        let vi = usize::from(v - 1);
        let mut changed = true;
        while changed {
            changed = false;
            for i in 0..records.len() {
                let mut sum = 4usize; // record length prefix
                let mut known = true;
                for f in records[i].fields.iter().filter(|f| f.since <= v) {
                    let s = ty_min_at(&f.ty, vi, records, record_index, unions, union_index);
                    if s == usize::MAX {
                        known = false;
                        break;
                    }
                    sum = sum.saturating_add(s);
                }
                if known && sum < records[i].min_sizes[vi] {
                    records[i].min_sizes[vi] = sum;
                    changed = true;
                }
            }
            for i in 0..unions.len() {
                let mut best = unions[i].min_sizes[vi];
                for c in unions[i].cases.iter().filter(|c| c.since <= v) {
                    let payload_size = match &c.payload {
                        CheckedUnionPayload::Unit => Some(0usize),
                        CheckedUnionPayload::Tuple { ty, .. } => {
                            let s = ty_min_at(ty, vi, records, record_index, unions, union_index);
                            (s != usize::MAX).then_some(s)
                        }
                        CheckedUnionPayload::Struct(fields) => {
                            let mut sum = 0usize;
                            let mut ok = true;
                            for f in fields.iter().filter(|f| f.since <= v) {
                                let s = ty_min_at(
                                    &f.ty,
                                    vi,
                                    records,
                                    record_index,
                                    unions,
                                    union_index,
                                );
                                if s == usize::MAX {
                                    ok = false;
                                    break;
                                }
                                sum = sum.saturating_add(s);
                            }
                            ok.then_some(sum)
                        }
                    };
                    if let Some(ps) = payload_size {
                        // 2 bytes case ID + 4 bytes record length + payload
                        best = best.min(6usize.saturating_add(ps));
                    }
                }
                if best < unions[i].min_sizes[vi] {
                    unions[i].min_sizes[vi] = best;
                    changed = true;
                }
            }
        }
        // Any inline reply union inactive at version v defaults to 6.
        for u in unions.iter_mut() {
            if u.min_sizes[vi] == usize::MAX {
                u.min_sizes[vi] = 6;
            }
        }
    }
}

fn ty_min_at(
    ty: &ResolvedType,
    vi: usize,
    records: &[CheckedRecord],
    record_index: &HashMap<String, usize>,
    unions: &[CheckedUnion],
    union_index: &HashMap<String, usize>,
) -> usize {
    match ty {
        ResolvedType::Primitive(p) => p.min_encoded_size(),
        ResolvedType::FixedBytes(n) => *n,
        ResolvedType::Handle(_) => 1,
        ResolvedType::List(_) => 4,
        ResolvedType::Option(_) => 1,
        ResolvedType::Record(name) => records[record_index[name]].min_sizes[vi],
        ResolvedType::Union(name) => unions[union_index[name]].min_sizes[vi],
    }
}
