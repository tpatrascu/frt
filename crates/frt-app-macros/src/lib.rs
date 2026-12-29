//! The macros of the app library. Use them through `frt`, or `frt_app`, which documents them.
//!
//! All of them read `schema.sql` next to the `Cargo.toml` of the app, and check everything with the
//! parser and planner of fdb. They protect nothing. A hostile app can leave them out, so the store
//! checks everything itself.

mod app;
mod command;
mod input;
mod library;
mod names;
mod query;
mod schema;
mod source;
mod test;
#[cfg(test)]
mod tests;
mod types;

use proc_macro::TokenStream;

use input::{Kind, Queries, Single};

/// See `frt_app::schema`.
#[proc_macro]
pub fn schema(input: TokenStream) -> TokenStream {
    finish(syn::parse(input).and_then(|path| schema::expand(&path)))
}

/// See `frt_app::live_query`.
#[proc_macro]
pub fn live_query(input: TokenStream) -> TokenStream {
    single(input, Kind::Live)
}

/// See `frt_app::query`.
#[proc_macro]
pub fn query(input: TokenStream) -> TokenStream {
    single(input, Kind::Single)
}

/// See `frt_app::local_view`.
#[proc_macro]
pub fn local_view(input: TokenStream) -> TokenStream {
    single(input, Kind::View)
}

/// See `frt_app::queries`.
#[proc_macro]
pub fn queries(input: TokenStream) -> TokenStream {
    finish(syn::parse::<Queries>(input).and_then(|queries| query::expand(&queries)))
}

/// See `frt_app::command`.
#[proc_macro_attribute]
pub fn command(options: TokenStream, function: TokenStream) -> TokenStream {
    let expand = || {
        let options: command::Options = syn::parse(options)?;
        command::expand(&options, syn::parse(function)?)
    };
    finish(expand())
}

/// See `frt::app`.
#[proc_macro_attribute]
pub fn app(options: TokenStream, function: TokenStream) -> TokenStream {
    finish(syn::parse(function).and_then(|function| app::expand(&options.into(), &function)))
}

/// See `frt::test`.
#[proc_macro_attribute]
pub fn test(options: TokenStream, function: TokenStream) -> TokenStream {
    let expand = || test::expand(&syn::parse(options)?, syn::parse(function)?);
    finish(expand())
}

fn single(input: TokenStream, kind: Kind) -> TokenStream {
    let parsed = syn::parse::<Single>(input);
    finish(parsed.and_then(|single| query::expand(&single.into_queries(kind))))
}

fn finish(result: syn::Result<proc_macro2::TokenStream>) -> TokenStream {
    let tokens = result.unwrap_or_else(syn::Error::into_compile_error);
    library::named(tokens).into()
}
