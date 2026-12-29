//! The name that the app has given to the library.

use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Group, Ident, TokenStream, TokenTree};

/// What the generated code writes instead of the name. No app has a crate with this one.
const PLACE: &str = "__frt";
/// The same for the library of the tests.
const TEST_PLACE: &str = "__frt_test";

/// An app depends on `frt`, and the crates inside of it on `frt-app`. Both can be renamed.
fn name() -> String {
    find(&["frt", "frt-app"])
}

fn find(packages: &[&str]) -> String {
    for package in packages {
        match crate_name(package) {
            Ok(FoundCrate::Name(name)) => return name,
            // Its own tests and examples.
            Ok(FoundCrate::Itself) => return package.replace('-', "_"),
            Err(_) => {}
        }
    }
    // The error of the compiler says what is missing.
    packages[0].replace('-', "_")
}

/// Put the names into the generated code. Everything keeps its place in the source.
pub fn named(tokens: TokenStream) -> TokenStream {
    let tokens = replace(tokens, PLACE, &name());
    // Most code has nothing to do with tests, and no such library.
    match has_place(tokens.clone(), TEST_PLACE) {
        true => replace(tokens, TEST_PLACE, &find(&["frt-test"])),
        false => tokens,
    }
}

fn replace(tokens: TokenStream, place: &str, name: &str) -> TokenStream {
    let token = |token| match token {
        TokenTree::Ident(ident) if ident == place => {
            let new = syn::parse_str::<Ident>(name);
            let mut new = new.unwrap_or_else(|_| Ident::new_raw(name, ident.span()));
            new.set_span(ident.span());
            TokenTree::Ident(new)
        }
        // Whatever the developer wrote stays as it is, because a new group knows less about its place.
        TokenTree::Group(group) if has_place(group.stream(), place) => {
            let mut new = Group::new(group.delimiter(), replace(group.stream(), place, name));
            new.set_span(group.span());
            TokenTree::Group(new)
        }
        other => other,
    };
    tokens.into_iter().map(token).collect()
}

fn has_place(tokens: TokenStream, place: &str) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == place,
        TokenTree::Group(group) => has_place(group.stream(), place),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn only_the_place_gets_the_name() {
        let found = replace(
            quote!(::__frt::A {
                b: [::__frt::C],
                d: ::frt_app::E
            }),
            PLACE,
            "mine",
        );
        let expected = quote!(::mine::A {
            b: [::mine::C],
            d: ::frt_app::E
        });
        assert_eq!(found.to_string(), expected.to_string());
    }
}
