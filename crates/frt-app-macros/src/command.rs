//! `#[command]`: the type with the data of a command, and checks of its SQL.

use std::collections::{BTreeMap, HashMap};

use fdb_query::types::DataType;
use frt_app_schema::query::check_named;
use frt_app_schema::{AppSchema, Param, ParamType, Translated, dml};
use proc_macro2::{Span, TokenStream, TokenTree};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::visit_mut::{self, VisitMut};
use syn::{
    Expr, ExprField, ExprLit, ExprMethodCall, FnArg, Ident, ItemFn, Lit, LitStr, Local, Member,
    Pat, ReturnType, Token, Type,
};

use crate::names::command_name;
use crate::source::{line, load, sql_error};
use crate::types::{data_type, item_type, param_type, rust_type, value_type};

/// `done_when = Confirmed, retry, schema = "path"`
#[derive(Default)]
pub struct Options {
    done_when: Option<Ident>,
    retry: Option<Span>,
    schema: Option<LitStr>,
}

const LEVELS: [&str; 4] = ["Saved", "Confirmed", "Received", "Agreed"];

impl Parse for Options {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let mut options = Self::default();
        while !input.is_empty() {
            let name = input.call(Ident::parse_any)?;
            let twice = match name.to_string().as_str() {
                "done_when" => {
                    input.parse::<Token![=]>()?;
                    let level: Ident = input.parse()?;
                    if !LEVELS.contains(&level.to_string().as_str()) {
                        let text = format!("done_when can be {}", LEVELS.join(", "));
                        return Err(syn::Error::new(level.span(), text));
                    }
                    options.done_when.replace(level).is_some()
                }
                "retry" => options.retry.replace(name.span()).is_some(),
                "schema" => {
                    input.parse::<Token![=]>()?;
                    options.schema.replace(input.parse()?).is_some()
                }
                other => {
                    let text = format!(
                        "there is no option `{other}`, only `done_when`, `retry` and `schema`"
                    );
                    return Err(syn::Error::new(name.span(), text));
                }
            };
            if twice {
                let text = format!("`{name}` is there twice");
                return Err(syn::Error::new(name.span(), text));
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(options)
    }
}

pub fn expand(options: &Options, mut function: ItemFn) -> syn::Result<TokenStream> {
    let (stage, arguments) = signature(&function)?;
    let name = &function.sig.ident;
    let Some(ident) = command_name(&name.unraw().to_string(), name.span()) else {
        let text = "a command needs a name with a letter, such as `complete_task`";
        return Err(syn::Error::new(name.span(), text));
    };
    // Before the statements in it are replaced.
    let calls = calls(function.block.to_token_stream());
    let (call_names, call_lines): (Vec<_>, Vec<_>) = calls.into_iter().unzip();
    let text = name.unraw().to_string();
    let place = line(name.span());
    let mut statements = Statements {
        options,
        command: text.clone(),
        id: String::new(),
        stage,
        types: arguments.iter().cloned().collect(),
        schema: None,
        tracking: TokenStream::new(),
        found: Vec::new(),
        errors: None,
    };
    Lets(&mut statements.types).visit_block_mut(&mut function.block);
    statements.visit_block_mut(&mut function.block);
    if let Some(errors) = statements.errors {
        return Err(errors);
    }
    let Statements {
        tracking, found, ..
    } = &statements;

    let attributes: Vec<_> = (function.attrs.iter())
        .filter(|attribute| attribute.path().is_ident("doc") || attribute.path().is_ident("cfg"))
        .collect();
    let visibility = &function.vis;
    let (names, types): (Vec<_>, Vec<_>) = arguments.iter().cloned().unzip();
    let default = Ident::new("Saved", Span::call_site());
    let done_when = options.done_when.as_ref().unwrap_or(&default);
    let retry = options.retry.is_some();
    Ok(quote! {
        #tracking

        #function

        #(#attributes)*
        #[derive(Debug, Clone, PartialEq)]
        #visibility struct #ident {
            #(pub #names: #types,)*
        }

        impl ::__frt::Command for #ident {
            const INFO: ::__frt::CommandInfo = ::__frt::CommandInfo {
                name: #text,
                done_when: ::__frt::DoneWhen::#done_when,
                retry: #retry,
                statements: &[#(#found),*],
            };

            fn run(&self, tx: &mut ::__frt::Stage) -> ::__frt::Result {
                ::__frt::__item!(::__frt::private::Item::Command {
                    name: #text,
                    file: ::core::file!(),
                    line: #place,
                    calls: &[#((#call_names, #call_lines)),*],
                });
                #name(tx #(, ::core::clone::Clone::clone(&self.#names))*)
            }
        }
    })
}

/// The functions that are called with a `.`, also in macros such as `ensure!`, and their first lines.
/// They only explain in a report which command needs what.
fn calls(tokens: TokenStream) -> BTreeMap<String, u32> {
    fn look(tokens: TokenStream, found: &mut BTreeMap<String, u32>) {
        let mut after_dot = false;
        for token in tokens {
            if let (true, TokenTree::Ident(name)) = (after_dot, &token) {
                let name_text = name.unraw().to_string();
                found.entry(name_text).or_insert(line(name.span()));
            }
            after_dot = matches!(&token, TokenTree::Punct(punct) if punct.as_char() == '.');
            if let TokenTree::Group(group) = token {
                look(group.stream(), found);
            }
        }
    }
    let mut found = BTreeMap::new();
    look(tokens, &mut found);
    found
}

/// The name of the staging area, and the data of the command.
fn signature(function: &ItemFn) -> syn::Result<(Ident, Vec<(Ident, Type)>)> {
    let sig = &function.sig;
    let wrong = |span: Span, text: &str| Err(syn::Error::new(span, text));
    if let Some(token) = &sig.asyncness {
        return wrong(
            token.span,
            "a command cannot be async. It has a thread of its own",
        );
    }
    if !sig.generics.params.is_empty() {
        return wrong(
            sig.generics.span(),
            "a command cannot be generic, because it is stored as data",
        );
    }
    if matches!(sig.output, ReturnType::Default) {
        return wrong(
            sig.ident.span(),
            "a command must return frt_app::Result<()>",
        );
    }
    let mut arguments = Vec::new();
    for argument in &sig.inputs {
        let FnArg::Typed(argument) = argument else {
            return wrong(argument.span(), "a command is a function without `self`");
        };
        let Pat::Ident(name) = &*argument.pat else {
            return wrong(argument.pat.span(), "a parameter of a command needs a name");
        };
        arguments.push((name.ident.clone(), (*argument.ty).clone()));
    }
    let is_stage = |(_, ty): &(Ident, Type)| match ty {
        Type::Reference(ty) => ty.mutability.is_some(),
        _ => false,
    };
    if !arguments.first().is_some_and(is_stage) {
        let text = "the first parameter of a command must be `tx: &mut Stage`";
        return wrong(sig.ident.span(), text);
    }
    let (stage, _) = arguments.remove(0);
    for (_, ty) in &arguments {
        if let Type::Reference(_) = ty {
            let text = "a command is stored as data, so it cannot have a reference. Use String \
                        instead of &str";
            return wrong(ty.span(), text);
        }
    }
    Ok((stage, arguments))
}

/// Finds the types of `let value: i64 = ...`. If the same name has another type elsewhere, the
/// compiler notices it, because the generated code names the type.
struct Lets<'a>(&'a mut HashMap<Ident, Type>);

impl VisitMut for Lets<'_> {
    fn visit_local_mut(&mut self, local: &mut Local) {
        if let Pat::Type(pattern) = &local.pat
            && let Pat::Ident(name) = &*pattern.pat
        {
            let ty = (*pattern.ty).clone();
            self.0.entry(name.ident.clone()).or_insert(ty);
        }
        visit_mut::visit_local_mut(self, local);
    }
}

/// Checks each `tx.sql("...", ...)` and replaces it.
struct Statements<'a> {
    options: &'a Options,
    /// The name of the function.
    command: String,
    /// Of the schema.
    id: String,
    stage: Ident,
    types: HashMap<Ident, Type>,
    /// Only read if there is any SQL.
    schema: Option<std::sync::Arc<AppSchema>>,
    tracking: TokenStream,
    found: Vec<TokenStream>,
    errors: Option<syn::Error>,
}

impl VisitMut for Statements<'_> {
    fn visit_expr_mut(&mut self, expr: &mut Expr) {
        visit_mut::visit_expr_mut(self, expr);
        let Expr::MethodCall(call) = expr else {
            return;
        };
        let is_stage =
            matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident(&self.stage));
        if !is_stage || call.method != "sql" {
            return;
        }
        match self.statement(call) {
            Ok(tokens) => *expr = Expr::Verbatim(tokens),
            Err(error) => match &mut self.errors {
                Some(errors) => errors.combine(error),
                none => *none = Some(error),
            },
        }
    }
}

/// A value of a statement, with its type in SQL and in Rust.
struct Typed {
    data_type: DataType,
    rust: TokenStream,
    value: TokenStream,
    span: Span,
}

impl Statements<'_> {
    fn schema(&mut self) -> syn::Result<std::sync::Arc<AppSchema>> {
        if let Some(schema) = &self.schema {
            return Ok(schema.clone());
        }
        let loaded = load(self.options.schema.as_ref())?;
        self.tracking = loaded.tracking;
        self.id = loaded.id;
        Ok(self.schema.insert(loaded.schema).clone())
    }

    fn statement(&mut self, call: &ExprMethodCall) -> syn::Result<TokenStream> {
        let schema = self.schema()?;
        let mut arguments = call.args.iter();
        let Some(Expr::Lit(ExprLit {
            lit: Lit::Str(sql), ..
        })) = arguments.next()
        else {
            let text = "tx.sql needs its SQL as a text in quotes, because it is checked while the \
                        app is compiled";
            return Err(syn::Error::new(call.span(), text));
        };
        let in_sql = |err| sql_error(sql, &err);
        let (statement, values) = match arguments.next() {
            None => self.named(&schema, sql)?,
            Some(values) => {
                if let Some(more) = arguments.next() {
                    let text = "several values belong into parentheses: (a, b)";
                    return Err(syn::Error::new(more.span(), text));
                }
                let values: Vec<_> = match values {
                    Expr::Tuple(tuple) => tuple.elems.iter().collect(),
                    value => vec![value],
                };
                let values = values.into_iter().map(|value| self.typed(&schema, value));
                let values = values.collect::<syn::Result<Vec<_>>>()?;
                let types: Vec<_> = values.iter().map(|value| value.data_type).collect();
                let statement = Translated::from_question_marks(&sql.value(), &types);
                (statement.map_err(in_sql)?, values)
            }
        };
        check_named(&statement).map_err(in_sql)?;
        dml::check(&schema, &statement).map_err(in_sql)?;
        let text = statement.text();
        let types = statement
            .params
            .iter()
            .map(|param| data_type(param.data_type));
        let constant = quote!(::__frt::Statement { sql: #text, params: &[#(#types),*] });
        self.found.push(constant.clone());
        let types = statement.params.iter();
        let types = types.map(|param| item_type(param.data_type));
        let (id, command, line) = (&self.id, &self.command, line(sql.span()));
        let item = quote! {
            ::__frt::__item!(::__frt::private::Item::Statement {
                schema: #id,
                command: #command,
                file: ::core::file!(),
                line: #line,
                sql: #text,
                params: &[#(#types),*],
            });
        };
        let values = values.iter().map(|typed| {
            // An error in the generated code shows at the value.
            let Typed {
                rust, value, span, ..
            } = typed;
            quote_spanned!(*span=> ::__frt::ToValue::to_value(
                ::core::convert::identity::<&#rust>(&(#value)),
            ))
        });
        let stage = &self.stage;
        Ok(quote! {
            #stage.run_statement(
                {
                    #item
                    const { &#constant }
                },
                ::std::vec![#(#values),*],
            )
        })
    }

    /// `$name` and `$id.space`, for parameters of the command.
    fn named(&self, schema: &AppSchema, sql: &LitStr) -> syn::Result<(Translated, Vec<Typed>)> {
        let known = self.types.iter().filter_map(|(name, ty)| {
            // Whatever has another type can still be used elsewhere in the command.
            let found = param_type(ty, schema).ok()?;
            Some(Param::new(name.unraw().to_string(), found))
        });
        let mut known: Vec<_> = known.collect();
        known.sort_by(|a, b| a.name.cmp(&b.name));
        let statement = Translated::with_some_of(&sql.value(), &known);
        let statement = statement.map_err(|err| sql_error(sql, &err))?;
        let values = statement.params.iter().map(|param| {
            let (name, ty) = (self.types.iter())
                .find(|(name, _)| name.unraw() == param.param)
                .expect("only known names are accepted");
            let (rust, value) = match &param.field {
                Some(field) => {
                    let field = format_ident!("{field}");
                    (rust_type(param.data_type, false), quote!(#name.#field))
                }
                None => (quote!(#ty), quote!(#name)),
            };
            Typed {
                data_type: param.data_type,
                rust,
                value,
                span: sql.span(),
            }
        });
        let values = values.collect();
        Ok((statement, values))
    }

    /// The value for a `?`. A macro cannot ask the compiler for its type, so it has to see it.
    fn typed(&self, schema: &AppSchema, expr: &Expr) -> syn::Result<Typed> {
        let found = |data_type, optional| Typed {
            data_type,
            rust: rust_type(data_type, optional),
            value: quote!(#expr),
            span: expr.span(),
        };
        let unknown = || {
            let text = "the macro does not see which type this value has. Make it a parameter of \
                        the command, or write `let value: i64 = ...` before";
            Err(syn::Error::new(expr.span(), text))
        };
        let known = |ty: &Type| match value_type(ty) {
            Ok((data_type, optional)) => Ok(found(data_type, optional)),
            Err(error) => match param_type(ty, schema) {
                Ok(ParamType::Fields(fields)) => {
                    let name = quote!(#expr).to_string();
                    let fields = fields.iter().map(|(field, _)| format!("{name}.{field}"));
                    let fields = fields.collect::<Vec<_>>().join(", ");
                    let text = format!("a key has several values. Use {fields}");
                    Err(syn::Error::new(expr.span(), text))
                }
                _ => {
                    let text = error.to_string();
                    Err(syn::Error::new(expr.span(), text))
                }
            },
        };
        match expr {
            Expr::Paren(inner) => self.typed(schema, &inner.expr),
            Expr::Group(inner) => self.typed(schema, &inner.expr),
            Expr::Cast(cast) => known(&cast.ty),
            Expr::Path(path) => match path.path.get_ident().and_then(|name| self.types.get(name)) {
                Some(ty) => known(ty),
                None => unknown(),
            },
            Expr::Field(ExprField {
                base,
                member: Member::Named(member),
                ..
            }) => {
                let Expr::Path(path) = &**base else {
                    return unknown();
                };
                let ty = path.path.get_ident().and_then(|name| self.types.get(name));
                let Some(Ok(ParamType::Fields(fields))) = ty.map(|ty| param_type(ty, schema))
                else {
                    return unknown();
                };
                let name = member.unraw().to_string();
                match fields.iter().find(|(field, _)| *field == name) {
                    Some((_, data_type)) => Ok(found(*data_type, false)),
                    None => unknown(),
                }
            }
            Expr::Lit(ExprLit { lit, .. }) => match lit {
                Lit::Bool(_) => Ok(found(DataType::Bool, false)),
                Lit::Int(_) | Lit::Float(_) | Lit::Str(_) => {
                    let text = "a constant can be in the SQL itself";
                    Err(syn::Error::new(expr.span(), text))
                }
                _ => unknown(),
            },
            _ => unknown(),
        }
    }
}
