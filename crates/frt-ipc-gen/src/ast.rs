//! AST types for the FRT IPC interface definition language.

use std::fmt;

/// Source position for error reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub line: usize,
    pub col: usize,
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// Built-in handle kinds (`handle<kind>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HandleKind {
    Region,
    Buffer,
    Staging,
    Channel,
    File,
}

impl HandleKind {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "region" => Some(Self::Region),
            "buffer" => Some(Self::Buffer),
            "staging" => Some(Self::Staging),
            "channel" => Some(Self::Channel),
            "file" => Some(Self::File),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Buffer => "buffer",
            Self::Staging => "staging",
            Self::Channel => "channel",
            Self::File => "file",
        }
    }

    pub fn rust_type(self) -> &'static str {
        match self {
            Self::Region => "frt_ipc::RegionFd",
            Self::Buffer => "frt_ipc::BufferFd",
            Self::Staging => "frt_ipc::StagingFd",
            Self::Channel => "frt_ipc::ChannelFd",
            Self::File => "frt_ipc::FileFd",
        }
    }
}

/// Scalar and length-prefixed primitive wire types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Primitive {
    Bool,
    U8,
    U16,
    U32,
    U64,
    I32,
    I64,
    F32,
    F64,
    Text,
    Bytes,
    /// 32 bytes that are never printed.
    Secret32,
}

impl Primitive {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "bool" => Some(Self::Bool),
            "u8" => Some(Self::U8),
            "u16" => Some(Self::U16),
            "u32" => Some(Self::U32),
            "u64" => Some(Self::U64),
            "i32" => Some(Self::I32),
            "i64" => Some(Self::I64),
            "f32" => Some(Self::F32),
            "f64" => Some(Self::F64),
            "text" => Some(Self::Text),
            "bytes" => Some(Self::Bytes),
            "secret32" => Some(Self::Secret32),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U8 => "u8",
            Self::U16 => "u16",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I32 => "i32",
            Self::I64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Text => "text",
            Self::Bytes => "bytes",
            Self::Secret32 => "secret32",
        }
    }

    pub fn min_encoded_size(self) -> usize {
        match self {
            Self::Bool | Self::U8 => 1,
            Self::U16 => 2,
            Self::U32 | Self::I32 | Self::F32 | Self::Text | Self::Bytes => 4,
            Self::U64 | Self::I64 | Self::F64 => 8,
            Self::Secret32 => 32,
        }
    }
}

/// Unresolved type expression produced by the parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeExpr {
    Primitive(Primitive),
    FixedBytes(usize),
    Handle(HandleKind),
    List(Box<TypeExpr>),
    Option(Box<TypeExpr>),
    Named(String),
}

/// Default value literal for evolved (`@since > 1`) fields.
#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Bool(bool),
    Int(i128),
    Float(f64),
    Str(String),
    EmptyList,
    None,
}

/// Field of a record, union struct case, method argument list, or event argument list.
#[derive(Debug, Clone, PartialEq)]
pub struct Field {
    pub name: String,
    pub ty: TypeExpr,
    pub default: Option<Literal>,
    pub since: Option<u16>,
    pub span: Span,
}

/// Top-level `record` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct RecordDef {
    pub name: String,
    pub fields: Vec<Field>,
    pub span: Span,
}

/// Payload carried by a union case.
#[derive(Debug, Clone, PartialEq)]
pub enum UnionPayload {
    Unit,
    Tuple(TypeExpr),
    Struct(Vec<Field>),
}

/// One variant of a `union` or inline method sum return.
#[derive(Debug, Clone, PartialEq)]
pub struct UnionCase {
    pub name: String,
    pub payload: UnionPayload,
    pub since: Option<u16>,
    pub span: Span,
}

/// Top-level `union` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct UnionDef {
    pub name: String,
    pub cases: Vec<UnionCase>,
    pub span: Span,
}

/// Top-level `type Alias = Target` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeAlias {
    pub name: String,
    pub ty: TypeExpr,
    pub span: Span,
}

/// Return specification of an interface method.
#[derive(Debug, Clone, PartialEq)]
pub enum ReturnSpec {
    Unit,
    Single(TypeExpr),
    Stream(TypeExpr),
    Sum(Vec<UnionCase>),
}

/// Method declaration inside an `interface`.
#[derive(Debug, Clone, PartialEq)]
pub struct MethodDef {
    pub name: String,
    pub args: Vec<Field>,
    pub ret: ReturnSpec,
    pub since: u16,
    pub span: Span,
}

/// Server-to-client event declaration inside an `interface`.
#[derive(Debug, Clone, PartialEq)]
pub struct EventDef {
    pub name: String,
    pub args: Vec<Field>,
    pub coalesce: bool,
    pub since: u16,
    pub span: Span,
}

/// Top-level `interface Name @version { ... }` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct InterfaceDef {
    pub name: String,
    pub version: u16,
    pub methods: Vec<MethodDef>,
    pub events: Vec<EventDef>,
    pub span: Span,
}

/// Complete parsed schema file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Schema {
    pub aliases: Vec<TypeAlias>,
    pub records: Vec<RecordDef>,
    pub unions: Vec<UnionDef>,
    pub interfaces: Vec<InterfaceDef>,
}
