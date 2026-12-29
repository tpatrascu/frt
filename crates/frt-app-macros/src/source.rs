//! Finds `schema.sql`, and shows errors in SQL.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use frt_app_schema::{AppSchema, Error, schema_id};
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::LitStr;

/// The schema of an app, and what makes the compiler run the macro again when it changes.
pub struct Loaded {
    pub schema: Arc<AppSchema>,
    /// In the program, this stands for the database.
    pub id: String,
    pub tracking: TokenStream,
}

/// Read the `schema.sql` at this path in the folder of the app.
pub fn load(path: Option<&LitStr>) -> syn::Result<Loaded> {
    let span = path.map_or_else(Span::call_site, LitStr::span);
    let name = path.map_or_else(|| "schema.sql".into(), LitStr::value);
    let folder = std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default();
    let file = PathBuf::from(folder).join(&name);
    let text = std::fs::read_to_string(&file).map_err(|err| {
        let hint = match path {
            Some(_) => "The path starts at the folder with Cargo.toml",
            None => {
                "The macros expect it next to Cargo.toml. For another place, begin with \
                 #![schema = \"path/to/schema.sql\"]"
            }
        };
        let text = format!("cannot read {}: {err}. {hint}", file.display());
        syn::Error::new(span, text)
    })?;
    let schema = parse(&text).map_err(|err| {
        let excerpt = excerpt(&text, err.at);
        syn::Error::new(span, format!("{name}: {err}{excerpt}"))
    })?;
    Ok(Loaded {
        schema,
        id: schema_id(&text),
        tracking: quote! {
            const _: &[u8] = ::core::include_bytes!(
                ::core::concat!(::core::env!("CARGO_MANIFEST_DIR"), "/", #name)
            );
        },
    })
}

/// An app with many queries has only one schema, so the last one is kept.
fn parse(text: &str) -> Result<Arc<AppSchema>, Error> {
    static LAST: Mutex<Option<(String, Arc<AppSchema>)>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((known, schema)) = &*last
        && known == text
    {
        return Ok(Arc::clone(schema));
    }
    let schema = Arc::new(AppSchema::parse(text)?);
    *last = Some((text.into(), Arc::clone(&schema)));
    Ok(schema)
}

/// An error at a SQL text. The compiler can only point to the whole text, so the message shows the
/// line.
pub fn sql_error(sql: &LitStr, err: &Error) -> syn::Error {
    let excerpt = excerpt(&sql.value(), err.at);
    syn::Error::new(sql.span(), format!("{err}{excerpt}"))
}

/// The line of a name, for the items in the program.
pub fn line(span: Span) -> u32 {
    span.start().line.try_into().unwrap_or(u32::MAX)
}

fn excerpt(text: &str, at: Option<(u64, u64)>) -> String {
    let Some((line, column)) = at else {
        return String::new();
    };
    let position = |number: u64| {
        usize::try_from(number)
            .unwrap_or(usize::MAX)
            .saturating_sub(1)
    };
    let Some(line) = text.lines().nth(position(line)) else {
        return String::new();
    };
    // A tab stays a tab, so that the mark is below the right place.
    let before = line.chars().take(position(column));
    let space: String = before
        .map(|char| if char == '\t' { '\t' } else { ' ' })
        .collect();
    format!("\n\n    {line}\n    {space}^")
}
