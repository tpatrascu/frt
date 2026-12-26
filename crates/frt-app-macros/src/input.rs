//! What a developer writes in a macro.

use proc_macro2::Span;
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{
    Attribute, Expr, ExprLit, Ident, Lit, LitStr, Meta, Path, Token, Type, braced, parenthesized,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Live,
    Single,
    View,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Live => "live_query!",
            Self::Single => "query!",
            Self::View => "local_view!",
        }
    }
}

/// The content of `queries!`.
pub struct Queries {
    /// `#![schema = "..."]` in the first line.
    pub schema: Option<LitStr>,
    pub list: Vec<(Kind, Declaration)>,
}

impl Parse for Queries {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let schema = schema_path(input)?;
        let mut list = Vec::new();
        while !input.is_empty() {
            let attrs = Attribute::parse_outer(input)?;
            let name = Ident::parse_any(input)?;
            let kind = match name.to_string().as_str() {
                "live_query" => Kind::Live,
                "query" => Kind::Single,
                "local_view" => Kind::View,
                other => {
                    let text = format!(
                        "queries! can only contain live_query!, query! and local_view!, not `{other}`"
                    );
                    return Err(syn::Error::new(name.span(), text));
                }
            };
            input.parse::<Token![!]>()?;
            let content;
            braced!(content in input);
            let mut declaration: Declaration = content.parse()?;
            declaration.attrs.splice(0..0, attrs);
            list.push((kind, declaration));
            let _ = input.parse::<Option<Token![;]>>()?;
        }
        Ok(Self { schema, list })
    }
}

/// The content of a macro for one query.
pub struct Single {
    schema: Option<LitStr>,
    declaration: Declaration,
}

impl Single {
    pub fn into_queries(self, kind: Kind) -> Queries {
        Queries {
            schema: self.schema,
            list: vec![(kind, self.declaration)],
        }
    }
}

impl Parse for Single {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        Ok(Self {
            schema: schema_path(input)?,
            declaration: input.parse()?,
        })
    }
}

fn schema_path(input: ParseStream<'_>) -> syn::Result<Option<LitStr>> {
    let mut path = None;
    for attribute in Attribute::parse_inner(input)? {
        let value = match &attribute.meta {
            Meta::NameValue(meta) if meta.path.is_ident("schema") => match &meta.value {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(value),
                    ..
                }) => Some(value.clone()),
                _ => None,
            },
            _ => None,
        };
        if value.is_none() || path.is_some() {
            let text = "only one #![schema = \"path/to/schema.sql\"] is possible here";
            return Err(syn::Error::new_spanned(attribute, text));
        }
        path = value;
    }
    Ok(path)
}

/// `Name(param: Type) from Other(column: Type) -> Row { key: (a, b), order: c } = "SELECT ..."`
pub struct Declaration {
    pub attrs: Vec<Attribute>,
    pub name: Ident,
    pub params: Vec<Field>,
    pub from: Vec<From>,
    pub row: Ident,
    pub key: Option<Columns>,
    pub order: Option<Columns>,
    pub window: Option<Columns>,
    pub sql: LitStr,
}

pub struct Field {
    pub name: Ident,
    pub ty: Type,
}

/// What a view says about another query that it reads.
pub struct From {
    pub query: Path,
    pub columns: Vec<Field>,
}

/// `a` or `(a, b)`
pub struct Columns {
    pub span: Span,
    pub names: Vec<Ident>,
}

impl Parse for Declaration {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let attrs = Attribute::parse_outer(input)?;
        let name = input.parse()?;
        let params = fields(input)?;
        let mut from = Vec::new();
        if input.peek(Ident) && input.fork().parse::<Ident>()? == "from" {
            input.parse::<Ident>()?;
            loop {
                let query = input.call(Path::parse_mod_style)?;
                let columns = fields(input)?;
                from.push(From { query, columns });
                if input.parse::<Option<Token![,]>>()?.is_none() {
                    break;
                }
            }
        }
        input.parse::<Token![->]>()?;
        let mut declaration = Self {
            attrs,
            name,
            params,
            from,
            row: input.parse()?,
            key: None,
            order: None,
            window: None,
            sql: LitStr::new("", Span::call_site()),
        };
        if input.peek(syn::token::Brace) {
            let content;
            braced!(content in input);
            while !content.is_empty() {
                declaration.option(&content)?;
                if !content.is_empty() {
                    content.parse::<Token![,]>()?;
                }
            }
        }
        input.parse::<Token![=]>()?;
        declaration.sql = input.parse()?;
        let _ = input.parse::<Option<Token![;]>>()?;
        if !input.is_empty() {
            let text =
                "nothing can come after the SQL. Several queries belong into queries! { ... }";
            return Err(input.error(text));
        }
        Ok(declaration)
    }
}

impl Declaration {
    fn option(&mut self, input: ParseStream<'_>) -> syn::Result<()> {
        let name = Ident::parse_any(input)?;
        let place = match name.to_string().as_str() {
            "key" => &mut self.key,
            "order" => &mut self.order,
            "window" => &mut self.window,
            other => {
                let text =
                    format!("there is no option `{other}`, only `key`, `order` and `window`");
                return Err(syn::Error::new(name.span(), text));
            }
        };
        if place.is_some() {
            let text = format!("`{name}:` is there twice");
            return Err(syn::Error::new(name.span(), text));
        }
        input.parse::<Token![:]>()?;
        *place = Some(input.parse()?);
        Ok(())
    }
}

impl Parse for Columns {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if !input.peek(syn::token::Paren) {
            let name = Ident::parse_any(input)?;
            return Ok(Self {
                span: name.span(),
                names: vec![name],
            });
        }
        let content;
        let parentheses = parenthesized!(content in input);
        let names = Punctuated::<_, Token![,]>::parse_terminated_with(&content, Ident::parse_any)?;
        Ok(Self {
            span: parentheses.span.join(),
            names: names.into_iter().collect(),
        })
    }
}

fn fields(input: ParseStream<'_>) -> syn::Result<Vec<Field>> {
    let content;
    parenthesized!(content in input);
    let field = |input: ParseStream<'_>| {
        let name = Ident::parse_any(input)?;
        input.parse::<Token![:]>()?;
        let ty = input.parse()?;
        Ok(Field { name, ty })
    };
    let fields = Punctuated::<_, Token![,]>::parse_terminated_with(&content, field)?;
    Ok(fields.into_iter().collect())
}
