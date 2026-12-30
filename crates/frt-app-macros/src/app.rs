//! `#[frt::app]`: the function that describes an app becomes its start.

use std::path::PathBuf;

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{ItemFn, LitStr};

use crate::source;

pub fn expand(options: &TokenStream, function: &ItemFn) -> syn::Result<TokenStream> {
    let sig = &function.sig;
    if !options.is_empty() {
        return Err(syn::Error::new_spanned(
            options,
            "#[frt::app] has no options",
        ));
    }
    if sig.inputs.len() != 1 || !sig.generics.params.is_empty() || sig.asyncness.is_some() {
        let text = "the app is described by one function: `fn tasks(app: &mut App) { ... }`";
        return Err(syn::Error::new_spanned(sig, text));
    }
    if sig.ident == "main" {
        let text = "give it the name of the app. `#[frt::app]` writes `main` itself";
        return Err(syn::Error::new_spanned(&sig.ident, text));
    }
    let name = &sig.ident;
    let (databases, tracking) = databases()?;
    Ok(quote! {
        #function

        fn main() -> ::std::process::ExitCode {
            #tracking
            ::__frt::run(#name, &[#(#databases),*])
        }
    })
}

/// The databases in `frt.toml`, and what makes the compiler run the macro again when it changes.
fn databases() -> syn::Result<(Vec<TokenStream>, TokenStream)> {
    let folder = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let error = |text: String| syn::Error::new(Span::call_site(), text);
    let text = match std::fs::read_to_string(folder.join("frt.toml")) {
        Ok(text) => text,
        // Examples have none. `frt build` says what is missing.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), TokenStream::new()));
        }
        Err(err) => return Err(error(format!("cannot read frt.toml: {err}"))),
    };
    let databases = names(&text).into_iter().map(|(name, path)| {
        let schema = source::load(Some(&LitStr::new(&path, Span::call_site())))?.id;
        Ok(quote!(::__frt::DatabaseInfo { name: #name, schema: #schema }))
    });
    let tracking = quote! {
        const _: &[u8] = ::core::include_bytes!(
            ::core::concat!(::core::env!("CARGO_MANIFEST_DIR"), "/frt.toml")
        );
    };
    Ok((databases.collect::<syn::Result<_>>()?, tracking))
}

/// The name of each database, and the path of its schema.
///
/// `frt build` reads the same file strictly, and names every mistake with its line. So whatever is
/// not understood here is left out.
pub fn names(text: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut database = None;
    for line in text.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[') {
            let header = header.split(']').next().unwrap_or_default();
            let parts: Vec<_> = header.split('.').map(str::trim).collect();
            database = match parts[..] {
                ["database", name] => Some(name.to_owned()),
                _ => None,
            };
            continue;
        }
        let (Some(name), Some((key, value))) = (&database, line.split_once('=')) else {
            continue;
        };
        let value = value.trim().strip_prefix('"');
        let value = value.and_then(|value| value.split_once('"'));
        if let ("defines" | "schema", Some((path, _))) = (key.trim(), value) {
            found.push((name.clone(), path.to_owned()));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn databases_are_found_in_frt_toml() {
        let text = r#"
            [app]
            name = "Tasks" # [database.no]
            [database.tasks]
            defines = "schema.sql"  # a comment
            [database.tasks.only]
            schema = "not a path"
            [ database . contacts ]
            schema="sql/contacts.sql"
            uses = "ed25519:9f3c/People/contacts"
            # defines = "old.sql"
            [rights]
            optional = ["notifications"]
        "#;
        let expected = [("tasks", "schema.sql"), ("contacts", "sql/contacts.sql")];
        let expected = expected.map(|(name, path)| (name.to_owned(), path.to_owned()));
        assert_eq!(names(text), expected);
    }
}
