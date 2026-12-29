//! `#[frt::test]`: a function that gets the devices of a test becomes a test of cargo.

use std::path::PathBuf;

use proc_macro2::{Ident, Span, TokenStream};
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{ItemFn, LitInt, LitStr, Token};

use crate::app::names;
use crate::source;

/// What stands in the parentheses.
#[derive(Default)]
pub struct Options {
    /// How many orders are tried.
    runs: Option<LitInt>,
    /// The person whose device is the home.
    home: Option<Ident>,
    /// One of the databases in `frt.toml`.
    database: Option<Ident>,
    /// The path of a schema, for a program without `frt.toml`.
    schema: Option<LitStr>,
}

impl Parse for Options {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut options = Self::default();
        while !input.is_empty() {
            let name: Ident = input.parse()?;
            input.parse::<Token![=]>()?;
            let twice = match name.to_string().as_str() {
                "runs" => {
                    let runs: LitInt = input.parse()?;
                    if runs.base10_parse::<u32>()? == 0 {
                        let text = "a test needs at least one run";
                        return Err(syn::Error::new(runs.span(), text));
                    }
                    options.runs.replace(runs).is_some()
                }
                "home" => options.home.replace(input.parse()?).is_some(),
                "database" => options.database.replace(input.parse()?).is_some(),
                "schema" => options.schema.replace(input.parse()?).is_some(),
                _ => {
                    let text = "the options are `runs = 1000`, `home = bob`, `database = tasks` \
                                and `schema = \"path/to/schema.sql\"`";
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
        if let (Some(database), Some(_)) = (&options.database, &options.schema) {
            let text = "`database` and `schema` say the same. Leave one out";
            return Err(syn::Error::new(database.span(), text));
        }
        Ok(options)
    }
}

pub fn expand(options: &Options, mut function: ItemFn) -> syn::Result<TokenStream> {
    let sig = &function.sig;
    if sig.inputs.len() != 1 || !sig.generics.params.is_empty() || sig.asyncness.is_some() {
        let text = "a test gets the devices: `fn name(t: &mut Test) { ... }`";
        return Err(syn::Error::new_spanned(sig, text));
    }
    let (database, path) = database(options)?;
    // Shows errors in the schema, with their place.
    source::load(Some(&path))?;
    let option = |value: Option<TokenStream>| match value {
        Some(value) => quote!(::core::option::Option::Some(#value)),
        None => quote!(::core::option::Option::None),
    };
    let home = options.home.as_ref().map(ToString::to_string);
    let home = option(home.map(|person| quote!(#person)));
    let runs = option(options.runs.as_ref().map(|runs| quote!(#runs)));
    // `#[ignore]`, `#[should_panic]` and `#[cfg]` belong to the test, not to the function in it.
    let attributes = std::mem::take(&mut function.attrs);
    let name = &function.sig.ident;
    Ok(quote! {
        #(#attributes)*
        #[::core::prelude::v1::test]
        fn #name() {
            #function

            ::__frt_test::private::run(
                &::__frt_test::private::Setup {
                    name: ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name)),
                    database: ::__frt_test::private::Database {
                        name: #database,
                        path: #path,
                        text: ::core::include_str!(
                            ::core::concat!(::core::env!("CARGO_MANIFEST_DIR"), "/", #path)
                        ),
                    },
                    home: #home,
                    runs: #runs,
                },
                #name,
            );
        }
    })
}

/// The name of the database that the test is about, and the path of its schema.
fn database(options: &Options) -> syn::Result<(String, LitStr)> {
    if let Some(path) = &options.schema {
        return Ok((String::new(), path.clone()));
    }
    let folder = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    // Without this file, the schema has its usual place.
    let known = std::fs::read_to_string(folder.join("frt.toml")).unwrap_or_default();
    choose(names(&known), options.database.as_ref())
}

fn choose(known: Vec<(String, String)>, wanted: Option<&Ident>) -> syn::Result<(String, LitStr)> {
    let all: Vec<_> = known.iter().map(|(name, _)| name.clone()).collect();
    let all = all.join(", ");
    let span = wanted.map_or_else(Span::call_site, Ident::span);
    let path = |path: &str| LitStr::new(path, span);
    let mut fitting = known
        .iter()
        .filter(|(name, _)| wanted.is_none_or(|wanted| wanted == name));
    match (fitting.next(), fitting.next(), wanted) {
        (Some((name, found)), None, _) => Ok((name.clone(), path(found))),
        (None, _, None) => Ok((String::new(), path("schema.sql"))),
        (None, _, Some(wanted)) => {
            let text = format!("frt.toml has no database `{wanted}`. It has: {all}");
            Err(syn::Error::new(span, text))
        }
        (Some(_), Some(_), _) => {
            let text = format!(
                "frt.toml has several databases. Say which one the test is about, for example \
                 `#[frt::test(database = {})]`. It has: {all}",
                known[0].0
            );
            Err(syn::Error::new(span, text))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error<T>(result: syn::Result<T>) -> String {
        result.err().expect("an error").to_string()
    }

    #[test]
    fn a_test_is_about_one_database() {
        let list = |names: &[&str]| {
            let pair = |name: &&str| ((*name).to_owned(), format!("{name}.sql"));
            names.iter().map(pair).collect::<Vec<_>>()
        };
        let wanted = |name: &str| Ident::new(name, Span::call_site());
        let found = |known: &[&str], name: Option<&str>| {
            let (name, path) = choose(list(known), name.map(wanted).as_ref()).unwrap();
            (name, path.value())
        };
        assert_eq!(found(&[], None), (String::new(), "schema.sql".into()));
        assert_eq!(found(&["a"], None), ("a".into(), "a.sql".into()));
        assert_eq!(found(&["a", "b"], Some("b")), ("b".into(), "b.sql".into()));
        let several = error(choose(list(&["a", "b"]), None));
        assert!(several.contains("database = a"), "{several}");
        let unknown = error(choose(list(&["a", "b"]), Some(&wanted("c"))));
        assert!(unknown.contains("a, b"), "{unknown}");
    }

    #[test]
    fn wrong_options_have_a_reason() {
        let parse = |text: &str| error(syn::parse_str::<Options>(text));
        assert!(parse("homes = bob").contains("the options are"));
        assert!(parse("home = bob, home = ana").contains("twice"));
        assert!(parse("runs = 0").contains("at least one"));
        assert!(parse("database = a, schema = \"b.sql\"").contains("Leave one out"));
        syn::parse_str::<Options>("runs = 1000, home = bob, database = tasks,").unwrap();
    }

    #[test]
    fn a_test_needs_the_devices() {
        let function = syn::parse_quote!(
            fn nothing() {}
        );
        let reason = error(expand(&Options::default(), function));
        assert!(reason.contains("&mut Test"), "{reason}");
    }
}
