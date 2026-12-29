//! Canonical BLAKE3 hashing of validated interface definitions for broker matching.
//!
//! Ignores formatting, whitespace, comments, and `bytes32` vs `bytes<32>` spelling while
//! preserving all names, resolved types, handle kinds, field/case/method/event ordering,
//! defaults, `@coalesce`, and `@since` versions.

use std::collections::HashSet;

use crate::ast::{Literal, Primitive};
use crate::check::{
    CheckedEvent, CheckedField, CheckedInterface, CheckedMethod, CheckedReturn, CheckedUnionCase,
    CheckedUnionPayload, ResolvedType, ValidatedSchema,
};

struct CanonHasher(blake3::Hasher);

impl CanonHasher {
    fn new(domain: &[u8]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(domain);
        Self(h)
    }

    fn u8(&mut self, v: u8) {
        self.0.update(&[v]);
    }

    fn u16(&mut self, v: u16) {
        self.0.update(&v.to_le_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.0.update(&v.to_le_bytes());
    }

    fn str(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.0.update(s.as_bytes());
    }

    fn finish(self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }

    fn write_type(&mut self, ty: &ResolvedType) {
        match ty {
            ResolvedType::Primitive(p) => {
                self.u8(0);
                let tag = match p {
                    Primitive::Bool => 0,
                    Primitive::U8 => 1,
                    Primitive::U16 => 2,
                    Primitive::U32 => 3,
                    Primitive::U64 => 4,
                    Primitive::I32 => 5,
                    Primitive::I64 => 6,
                    Primitive::F32 => 7,
                    Primitive::F64 => 8,
                    Primitive::Text => 9,
                    Primitive::Bytes => 10,
                    Primitive::Secret32 => 11,
                };
                self.u8(tag);
            }
            ResolvedType::FixedBytes(n) => {
                self.u8(1);
                self.u32(*n as u32);
            }
            ResolvedType::Handle(k) => {
                self.u8(2);
                self.str(k.as_str());
            }
            ResolvedType::List(inner) => {
                self.u8(3);
                self.write_type(inner);
            }
            ResolvedType::Option(inner) => {
                self.u8(4);
                self.write_type(inner);
            }
            ResolvedType::Record(name) => {
                self.u8(5);
                self.str(name);
            }
            ResolvedType::Union(name) => {
                self.u8(6);
                self.str(name);
            }
        }
    }

    fn write_literal(&mut self, lit: Option<&Literal>) {
        match lit {
            None => self.u8(0),
            Some(Literal::Bool(b)) => {
                self.u8(1);
                self.u8(u8::from(*b));
            }
            Some(Literal::Int(v)) => {
                self.u8(2);
                self.0.update(&v.to_le_bytes());
            }
            Some(Literal::Float(v)) => {
                self.u8(3);
                self.0.update(&v.to_bits().to_le_bytes());
            }
            Some(Literal::Str(s)) => {
                self.u8(4);
                self.str(s);
            }
            Some(Literal::EmptyList) => self.u8(5),
            Some(Literal::None) => self.u8(6),
        }
    }

    fn write_field(&mut self, f: &CheckedField) {
        self.str(&f.name);
        self.write_type(&f.ty);
        self.write_literal(f.default.as_ref());
        self.u16(f.since);
    }

    fn write_union_case(&mut self, c: &CheckedUnionCase) {
        self.u16(c.id);
        self.str(&c.name);
        self.u16(c.since);
        match &c.payload {
            CheckedUnionPayload::Unit => self.u8(0),
            CheckedUnionPayload::Tuple { ty, .. } => {
                self.u8(1);
                self.write_type(ty);
            }
            CheckedUnionPayload::Struct(fields) => {
                self.u8(2);
                self.u32(fields.len() as u32);
                for f in fields {
                    self.write_field(f);
                }
            }
        }
    }

    fn write_method(&mut self, m: &CheckedMethod) {
        self.u16(m.id);
        self.str(&m.name);
        self.u16(m.since);
        self.u32(m.args.len() as u32);
        for arg in &m.args {
            self.write_field(arg);
        }
        match &m.ret {
            CheckedReturn::Unit => self.u8(0),
            CheckedReturn::Single(ty) => {
                self.u8(1);
                self.write_type(ty);
            }
            CheckedReturn::Stream(ty) => {
                self.u8(2);
                self.write_type(ty);
            }
            CheckedReturn::Sum(name) => {
                self.u8(3);
                self.str(name);
            }
        }
    }

    fn write_event(&mut self, e: &CheckedEvent) {
        self.u16(e.id);
        self.str(&e.name);
        self.u8(u8::from(e.coalesce));
        self.u16(e.since);
        self.u32(e.args.len() as u32);
        for arg in &e.args {
            self.write_field(arg);
        }
    }

    fn write_transitive_types(
        &mut self,
        ty: &ResolvedType,
        schema: &ValidatedSchema,
        visited: &mut HashSet<String>,
    ) {
        match ty {
            ResolvedType::Primitive(_) | ResolvedType::FixedBytes(_) | ResolvedType::Handle(_) => {}
            ResolvedType::List(inner) | ResolvedType::Option(inner) => {
                self.write_transitive_types(inner, schema, visited);
            }
            ResolvedType::Record(name) => {
                if !visited.insert(format!("r:{name}")) {
                    return;
                }
                let r = &schema.records[schema.record_index[name]];
                self.u8(0x10);
                self.str(&r.name);
                self.u32(r.fields.len() as u32);
                for f in &r.fields {
                    self.write_field(f);
                }
                for f in &r.fields {
                    self.write_transitive_types(&f.ty, schema, visited);
                }
            }
            ResolvedType::Union(name) => {
                if !visited.insert(format!("u:{name}")) {
                    return;
                }
                let u = &schema.unions[schema.union_index[name]];
                self.u8(0x11);
                self.str(&u.name);
                self.u32(u.cases.len() as u32);
                for c in &u.cases {
                    self.write_union_case(c);
                }
                for c in &u.cases {
                    match &c.payload {
                        CheckedUnionPayload::Unit => {}
                        CheckedUnionPayload::Tuple { ty, .. } => {
                            self.write_transitive_types(ty, schema, visited);
                        }
                        CheckedUnionPayload::Struct(fields) => {
                            for f in fields {
                                self.write_transitive_types(&f.ty, schema, visited);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Compute the canonical BLAKE3 hash of one interface and all types it transitively references.
pub fn hash_interface(schema: &ValidatedSchema, iface: &CheckedInterface) -> [u8; 32] {
    let mut h = CanonHasher::new(b"frt-ipc-interface-v1\0");
    h.str(&iface.name);
    h.u16(iface.version);
    h.u32(iface.methods.len() as u32);
    for m in &iface.methods {
        h.write_method(m);
    }
    h.u32(iface.events.len() as u32);
    for e in &iface.events {
        h.write_event(e);
    }
    let mut visited = HashSet::new();
    for m in &iface.methods {
        for arg in &m.args {
            h.write_transitive_types(&arg.ty, schema, &mut visited);
        }
        match &m.ret {
            CheckedReturn::Unit => {}
            CheckedReturn::Single(ty) | CheckedReturn::Stream(ty) => {
                h.write_transitive_types(ty, schema, &mut visited);
            }
            CheckedReturn::Sum(name) => {
                h.write_transitive_types(&ResolvedType::Union(name.clone()), schema, &mut visited);
            }
        }
    }
    for e in &iface.events {
        for arg in &e.args {
            h.write_transitive_types(&arg.ty, schema, &mut visited);
        }
    }
    h.finish()
}

/// Compute the canonical BLAKE3 hash of an entire validated schema file.
pub fn hash_schema(schema: &ValidatedSchema) -> [u8; 32] {
    let mut h = CanonHasher::new(b"frt-ipc-schema-v1\0");
    h.u32(schema.records.len() as u32);
    for r in &schema.records {
        h.str(&r.name);
        h.u32(r.fields.len() as u32);
        for f in &r.fields {
            h.write_field(f);
        }
    }
    h.u32(schema.unions.len() as u32);
    for u in &schema.unions {
        h.str(&u.name);
        h.u32(u.cases.len() as u32);
        for c in &u.cases {
            h.write_union_case(c);
        }
    }
    h.u32(schema.interfaces.len() as u32);
    for i in &schema.interfaces {
        let ih = hash_interface(schema, i);
        h.0.update(&ih);
    }
    h.finish()
}
