//! Recursive-descent parser for the FRT IPC interface definition language.

use std::fmt;

use crate::ast::{
    EventDef, Field, HandleKind, InterfaceDef, Literal, MethodDef, Primitive, RecordDef,
    ReturnSpec, Schema, Span, TypeAlias, TypeExpr, UnionCase, UnionDef, UnionPayload,
};

/// Syntax error with source position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub span: Span,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "parse error at {}: {}", self.span, self.message)
    }
}

impl std::error::Error for ParseError {}

#[derive(Debug, Clone, PartialEq)]
enum TokenKind {
    Ident(String),
    Int(i128),
    Float(f64),
    Str(String),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    LAngle,
    RAngle,
    Colon,
    Comma,
    Semi,
    Eq,
    Pipe,
    Question,
    At,
    Arrow,
    Eof,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    span: Span,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Lexer<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn span(&self) -> Span {
        Span {
            line: self.line,
            col: self.col,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.bytes.get(self.pos + 1).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if b.is_ascii_whitespace() {
                    self.bump();
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'/') && self.peek2() == Some(b'/') {
                while let Some(b) = self.bump() {
                    if b == b'\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn tokenize(mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();
        loop {
            self.skip_ws_and_comments();
            let span = self.span();
            let Some(b) = self.peek() else {
                tokens.push(Token {
                    kind: TokenKind::Eof,
                    span,
                });
                return Ok(tokens);
            };
            let kind = match b {
                b'{' => {
                    self.bump();
                    TokenKind::LBrace
                }
                b'}' => {
                    self.bump();
                    TokenKind::RBrace
                }
                b'(' => {
                    self.bump();
                    TokenKind::LParen
                }
                b')' => {
                    self.bump();
                    TokenKind::RParen
                }
                b'[' => {
                    self.bump();
                    TokenKind::LBracket
                }
                b']' => {
                    self.bump();
                    TokenKind::RBracket
                }
                b'<' => {
                    self.bump();
                    TokenKind::LAngle
                }
                b'>' => {
                    self.bump();
                    TokenKind::RAngle
                }
                b':' => {
                    self.bump();
                    TokenKind::Colon
                }
                b',' => {
                    self.bump();
                    TokenKind::Comma
                }
                b';' => {
                    self.bump();
                    TokenKind::Semi
                }
                b'=' => {
                    self.bump();
                    TokenKind::Eq
                }
                b'|' => {
                    self.bump();
                    TokenKind::Pipe
                }
                b'?' => {
                    self.bump();
                    TokenKind::Question
                }
                b'@' => {
                    self.bump();
                    TokenKind::At
                }
                b'-' if self.peek2() == Some(b'>') => {
                    self.bump();
                    self.bump();
                    TokenKind::Arrow
                }
                b'-' if self.peek2().is_some_and(|c| c.is_ascii_digit()) => {
                    self.lex_number(span)?
                }
                b'0'..=b'9' => self.lex_number(span)?,
                b'"' => self.lex_string(span)?,
                b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.lex_ident(),
                other => {
                    return Err(ParseError {
                        span,
                        message: format!("unexpected character {:?}", other as char),
                    });
                }
            };
            tokens.push(Token { kind, span });
        }
    }

    fn lex_ident(&mut self) -> TokenKind {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.bump();
            } else {
                break;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).unwrap();
        TokenKind::Ident(s.to_owned())
    }

    fn lex_number(&mut self, span: Span) -> Result<TokenKind, ParseError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.bump();
        }
        let mut is_float = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.bump();
            } else if b == b'.' && !is_float && self.peek2().is_some_and(|c| c.is_ascii_digit()) {
                is_float = true;
                self.bump();
            } else {
                break;
            }
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .unwrap()
            .replace('_', "");
        if is_float {
            let val: f64 = raw.parse().map_err(|_| ParseError {
                span,
                message: format!("invalid float literal '{raw}'"),
            })?;
            Ok(TokenKind::Float(val))
        } else {
            let val: i128 = raw.parse().map_err(|_| ParseError {
                span,
                message: format!("invalid integer literal '{raw}'"),
            })?;
            Ok(TokenKind::Int(val))
        }
    }

    fn lex_string(&mut self, span: Span) -> Result<TokenKind, ParseError> {
        self.bump(); // opening '"'
        let mut out = String::new();
        while let Some(b) = self.bump() {
            match b {
                b'"' => return Ok(TokenKind::Str(out)),
                b'\\' => {
                    let Some(esc) = self.bump() else {
                        return Err(ParseError {
                            span,
                            message: "unterminated escape in string literal".into(),
                        });
                    };
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'0' => out.push('\0'),
                        other => {
                            return Err(ParseError {
                                span: self.span(),
                                message: format!("unknown string escape '\\{}'", other as char),
                            });
                        }
                    }
                }
                b'\n' => {
                    return Err(ParseError {
                        span,
                        message: "unterminated string literal".into(),
                    });
                }
                other => {
                    // Advance full UTF-8 sequence if multi-byte.
                    let start = self.pos - 1;
                    let width = utf8_char_width(other);
                    for _ in 1..width {
                        if self.bump().is_none() {
                            return Err(ParseError {
                                span,
                                message: "unterminated UTF-8 character in string".into(),
                            });
                        }
                    }
                    let ch = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                        ParseError {
                            span,
                            message: "invalid UTF-8 in string literal".into(),
                        }
                    })?;
                    out.push_str(ch);
                }
            }
        }
        Err(ParseError {
            span,
            message: "unterminated string literal".into(),
        })
    }
}

fn utf8_char_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first & 0xe0 == 0xc0 {
        2
    } else if first & 0xf0 == 0xe0 {
        3
    } else {
        4
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
}

impl Parser {
    fn new(tokens: Vec<Token>) -> Self {
        Self { tokens, pos: 0 }
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.pos]
    }

    fn peek_at(&self, offset: usize) -> &Token {
        self.tokens
            .get(self.pos + offset)
            .unwrap_or_else(|| self.tokens.last().unwrap())
    }

    fn bump(&mut self) -> Token {
        let tok = self.tokens[self.pos].clone();
        if self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        tok
    }

    fn err(&self, message: impl Into<String>) -> ParseError {
        ParseError {
            span: self.peek().span,
            message: message.into(),
        }
    }

    fn expect(&mut self, expected: TokenKind, what: &str) -> Result<Span, ParseError> {
        if self.peek().kind == expected {
            Ok(self.bump().span)
        } else {
            Err(self.err(format!("expected {what}, got {:?}", self.peek().kind)))
        }
    }

    fn eat(&mut self, kind: TokenKind) -> bool {
        if self.peek().kind == kind {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect_ident(&mut self, what: &str) -> Result<(String, Span), ParseError> {
        match &self.peek().kind {
            TokenKind::Ident(name) => {
                let name = name.clone();
                let span = self.bump().span;
                Ok((name, span))
            }
            _ => Err(self.err(format!("expected {what}, got {:?}", self.peek().kind))),
        }
    }

    fn parse_schema(&mut self) -> Result<Schema, ParseError> {
        let mut schema = Schema::default();
        while self.peek().kind != TokenKind::Eof {
            let (kw, span) =
                self.expect_ident("top-level declaration (record, union, type, interface)")?;
            match kw.as_str() {
                "type" => schema.aliases.push(self.parse_alias(span)?),
                "record" => schema.records.push(self.parse_record(span)?),
                "union" => schema.unions.push(self.parse_union(span)?),
                "interface" => schema.interfaces.push(self.parse_interface(span)?),
                other => {
                    return Err(ParseError {
                        span,
                        message: format!(
                            "unexpected keyword '{other}' (expected record, union, type, or interface)"
                        ),
                    });
                }
            }
            self.eat(TokenKind::Semi);
        }
        Ok(schema)
    }

    fn parse_alias(&mut self, span: Span) -> Result<TypeAlias, ParseError> {
        let (name, _) = self.expect_ident("type alias name")?;
        self.expect(TokenKind::Eq, "'='")?;
        let ty = self.parse_type()?;
        Ok(TypeAlias { name, ty, span })
    }

    fn parse_record(&mut self, span: Span) -> Result<RecordDef, ParseError> {
        let (name, _) = self.expect_ident("record name")?;
        self.expect(TokenKind::LBrace, "'{'")?;
        let mut fields = Vec::new();
        while self.peek().kind != TokenKind::RBrace {
            fields.push(self.parse_field()?);
            let _ = self.eat(TokenKind::Comma) || self.eat(TokenKind::Semi);
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        Ok(RecordDef { name, fields, span })
    }

    fn parse_union(&mut self, span: Span) -> Result<UnionDef, ParseError> {
        let (name, _) = self.expect_ident("union name")?;
        self.expect(TokenKind::LBrace, "'{'")?;
        let mut cases = Vec::new();
        while self.peek().kind != TokenKind::RBrace {
            cases.push(self.parse_union_case(true)?);
            let _ = self.eat(TokenKind::Comma)
                || self.eat(TokenKind::Semi)
                || self.eat(TokenKind::Pipe);
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        Ok(UnionDef { name, cases, span })
    }

    fn parse_union_case(&mut self, allow_since: bool) -> Result<UnionCase, ParseError> {
        let (name, span) = self.expect_ident("union case name")?;
        let payload = if self.eat(TokenKind::LParen) {
            let p = self.parse_case_payload()?;
            self.expect(TokenKind::RParen, "')'")?;
            p
        } else {
            UnionPayload::Unit
        };
        let since = if allow_since && self.peek().kind == TokenKind::At {
            Some(self.parse_since_attr()?)
        } else {
            None
        };
        Ok(UnionCase {
            name,
            payload,
            since,
            span,
        })
    }

    fn parse_case_payload(&mut self) -> Result<UnionPayload, ParseError> {
        if self.peek().kind == TokenKind::RParen {
            return Ok(UnionPayload::Unit);
        }
        // Named struct fields if `ident : ...`.
        if matches!(self.peek().kind, TokenKind::Ident(_))
            && self.peek_at(1).kind == TokenKind::Colon
        {
            let mut fields = Vec::new();
            while self.peek().kind != TokenKind::RParen {
                fields.push(self.parse_field()?);
                if !self.eat(TokenKind::Comma) {
                    break;
                }
            }
            Ok(UnionPayload::Struct(fields))
        } else {
            let ty = self.parse_type()?;
            Ok(UnionPayload::Tuple(ty))
        }
    }

    fn parse_interface(&mut self, span: Span) -> Result<InterfaceDef, ParseError> {
        let (name, _) = self.expect_ident("interface name")?;
        self.expect(TokenKind::At, "'@version'")?;
        let version = self.expect_u16("interface version")?;
        self.expect(TokenKind::LBrace, "'{'")?;
        let mut methods = Vec::new();
        let mut events = Vec::new();
        while self.peek().kind != TokenKind::RBrace {
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "event") {
                let ev_span = self.bump().span;
                events.push(self.parse_event(ev_span)?);
            } else {
                methods.push(self.parse_method()?);
            }
            let _ = self.eat(TokenKind::Semi) || self.eat(TokenKind::Comma);
        }
        self.expect(TokenKind::RBrace, "'}'")?;
        Ok(InterfaceDef {
            name,
            version,
            methods,
            events,
            span,
        })
    }

    fn parse_method(&mut self) -> Result<MethodDef, ParseError> {
        let (name, span) = self.expect_ident("method name")?;
        let args = self.parse_arg_list()?;
        let ret = if self.eat(TokenKind::Arrow) {
            self.parse_return_spec()?
        } else {
            ReturnSpec::Unit
        };
        let since = if self.peek().kind == TokenKind::At {
            self.parse_since_attr()?
        } else {
            1
        };
        Ok(MethodDef {
            name,
            args,
            ret,
            since,
            span,
        })
    }

    fn parse_event(&mut self, span: Span) -> Result<EventDef, ParseError> {
        let (name, _) = self.expect_ident("event name")?;
        let args = self.parse_arg_list()?;
        let mut coalesce = false;
        let mut since = None;
        while self.peek().kind == TokenKind::At {
            let attr_span = self.bump().span;
            let (attr, _) = self.expect_ident("attribute name")?;
            match attr.as_str() {
                "coalesce" => {
                    if coalesce {
                        return Err(ParseError {
                            span: attr_span,
                            message: "duplicate @coalesce attribute".into(),
                        });
                    }
                    coalesce = true;
                }
                "since" => {
                    if since.is_some() {
                        return Err(ParseError {
                            span: attr_span,
                            message: "duplicate @since attribute".into(),
                        });
                    }
                    since = Some(self.expect_u16("version number after @since")?);
                }
                other => {
                    return Err(ParseError {
                        span: attr_span,
                        message: format!("unknown event attribute '@{other}'"),
                    });
                }
            }
        }
        Ok(EventDef {
            name,
            args,
            coalesce,
            since: since.unwrap_or(1),
            span,
        })
    }

    fn parse_arg_list(&mut self) -> Result<Vec<Field>, ParseError> {
        self.expect(TokenKind::LParen, "'('")?;
        let mut args = Vec::new();
        while self.peek().kind != TokenKind::RParen {
            if matches!(self.peek().kind, TokenKind::Ident(_))
                && self.peek_at(1).kind == TokenKind::Colon
            {
                args.push(self.parse_field()?);
            } else {
                // Allow positional type-only shorthand (e.g. `Pause(LiveId)`).
                let span = self.peek().span;
                let ty = self.parse_type()?;
                let default = if self.eat(TokenKind::Eq) {
                    Some(self.parse_literal()?)
                } else {
                    None
                };
                let since = if self.peek().kind == TokenKind::At {
                    Some(self.parse_since_attr()?)
                } else {
                    None
                };
                args.push(Field {
                    name: format!("arg{}", args.len()),
                    ty,
                    default,
                    since,
                    span,
                });
            }
            if !self.eat(TokenKind::Comma) {
                break;
            }
        }
        self.expect(TokenKind::RParen, "')'")?;
        Ok(args)
    }

    fn parse_return_spec(&mut self) -> Result<ReturnSpec, ParseError> {
        // `()` -> unit
        if self.peek().kind == TokenKind::LParen && self.peek_at(1).kind == TokenKind::RParen {
            self.bump();
            self.bump();
            return Ok(ReturnSpec::Unit);
        }
        // `stream [of] Type`
        if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "stream") {
            self.bump();
            if matches!(&self.peek().kind, TokenKind::Ident(s) if s == "of") {
                self.bump();
            }
            let item = self.parse_type()?;
            return Ok(ReturnSpec::Stream(item));
        }
        // Single named return `name: Type` (e.g. `-> hash: bytes32`).
        if matches!(self.peek().kind, TokenKind::Ident(_))
            && self.peek_at(1).kind == TokenKind::Colon
        {
            self.bump();
            self.bump();
            let ty = self.parse_type()?;
            return Ok(ReturnSpec::Single(ty));
        }
        // Inline sum starting with `CaseName(...)` or `CaseName | ...` or `Type | CaseName(...)`.
        let is_named_case = matches!(self.peek().kind, TokenKind::Ident(_))
            && matches!(self.peek_at(1).kind, TokenKind::LParen | TokenKind::Pipe);
        if is_named_case {
            let first = self.parse_union_case(false)?;
            if self.eat(TokenKind::Pipe) {
                let mut cases = vec![first];
                loop {
                    cases.push(self.parse_union_case(false)?);
                    if !self.eat(TokenKind::Pipe) {
                        break;
                    }
                }
                return Ok(ReturnSpec::Sum(cases));
            }
            // Single `CaseName(...)` without `|` is a 1-case sum (rare, but valid).
            return Ok(ReturnSpec::Sum(vec![first]));
        }

        let span = self.peek().span;
        let ty = self.parse_type()?;
        if self.eat(TokenKind::Pipe) {
            // Anonymous first arm, e.g. `-> [Row] | Rejected(Reason)`.
            let mut cases = vec![UnionCase {
                name: "Ok".into(),
                payload: UnionPayload::Tuple(ty),
                since: None,
                span,
            }];
            loop {
                cases.push(self.parse_union_case(false)?);
                if !self.eat(TokenKind::Pipe) {
                    break;
                }
            }
            Ok(ReturnSpec::Sum(cases))
        } else {
            Ok(ReturnSpec::Single(ty))
        }
    }

    fn parse_field(&mut self) -> Result<Field, ParseError> {
        let (name, span) = self.expect_ident("field name")?;
        self.expect(TokenKind::Colon, "':'")?;
        let ty = self.parse_type()?;
        let default = if self.eat(TokenKind::Eq) {
            Some(self.parse_literal()?)
        } else {
            None
        };
        let since = if self.peek().kind == TokenKind::At {
            Some(self.parse_since_attr()?)
        } else {
            None
        };
        Ok(Field {
            name,
            ty,
            default,
            since,
            span,
        })
    }

    fn parse_type(&mut self) -> Result<TypeExpr, ParseError> {
        let mut ty = if self.eat(TokenKind::LBracket) {
            let inner = self.parse_type()?;
            self.expect(TokenKind::RBracket, "']'")?;
            TypeExpr::List(Box::new(inner))
        } else {
            let (name, span) = self.expect_ident("type name")?;
            if name == "handle" {
                self.expect(TokenKind::LAngle, "'<' after handle")?;
                let (kind_name, kspan) = self.expect_ident("handle kind")?;
                self.expect(TokenKind::RAngle, "'>' after handle kind")?;
                let kind = HandleKind::parse(&kind_name).ok_or_else(|| ParseError {
                    span: kspan,
                    message: format!(
                        "unknown handle kind '{kind_name}' (expected region, buffer, staging, channel, or file)"
                    ),
                })?;
                TypeExpr::Handle(kind)
            } else if name == "bytes" && self.peek().kind == TokenKind::LAngle {
                self.bump();
                let n = self.expect_usize("fixed byte length")?;
                self.expect(TokenKind::RAngle, "'>' after fixed byte length")?;
                TypeExpr::FixedBytes(n)
            } else if let Some(prim) = Primitive::parse(&name) {
                TypeExpr::Primitive(prim)
            } else if let Some(rest) = name.strip_prefix("bytes")
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                let n: usize = rest.parse().map_err(|_| ParseError {
                    span,
                    message: format!("invalid fixed bytes type '{name}'"),
                })?;
                TypeExpr::FixedBytes(n)
            } else {
                TypeExpr::Named(name)
            }
        };
        while self.eat(TokenKind::Question) {
            ty = TypeExpr::Option(Box::new(ty));
        }
        Ok(ty)
    }

    fn parse_literal(&mut self) -> Result<Literal, ParseError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Int(v) => Ok(Literal::Int(v)),
            TokenKind::Float(v) => Ok(Literal::Float(v)),
            TokenKind::Str(s) => Ok(Literal::Str(s)),
            TokenKind::LBracket => {
                self.expect(TokenKind::RBracket, "']' for empty list default")?;
                Ok(Literal::EmptyList)
            }
            TokenKind::Ident(s) if s == "true" => Ok(Literal::Bool(true)),
            TokenKind::Ident(s) if s == "false" => Ok(Literal::Bool(false)),
            TokenKind::Ident(s) if s == "none" => Ok(Literal::None),
            other => Err(ParseError {
                span: tok.span,
                message: format!("expected default literal, got {other:?}"),
            }),
        }
    }

    fn parse_since_attr(&mut self) -> Result<u16, ParseError> {
        let span = self.expect(TokenKind::At, "'@'")?;
        let (attr, _) = self.expect_ident("attribute name")?;
        if attr != "since" {
            return Err(ParseError {
                span,
                message: format!("expected '@since', got '@{attr}'"),
            });
        }
        self.expect_u16("version number after @since")
    }

    fn expect_u16(&mut self, what: &str) -> Result<u16, ParseError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Int(v) if (0..=i128::from(u16::MAX)).contains(&v) => Ok(v as u16),
            _ => Err(ParseError {
                span: tok.span,
                message: format!("expected u16 {what}, got {:?}", tok.kind),
            }),
        }
    }

    fn expect_usize(&mut self, what: &str) -> Result<usize, ParseError> {
        let tok = self.bump();
        match tok.kind {
            TokenKind::Int(v) if v >= 0 && v <= i128::from(u32::MAX) => Ok(v as usize),
            _ => Err(ParseError {
                span: tok.span,
                message: format!("expected non-negative integer {what}, got {:?}", tok.kind),
            }),
        }
    }
}

/// Parse an interface definition source string into an AST [`Schema`].
pub fn parse(src: &str) -> Result<Schema, ParseError> {
    let tokens = Lexer::new(src).tokenize()?;
    Parser::new(tokens).parse_schema()
}
