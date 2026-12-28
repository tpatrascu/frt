//! The name that the app has given to the library.

use proc_macro_crate::{FoundCrate, crate_name};
use proc_macro2::{Group, Ident, TokenStream, TokenTree};

/// What the generated code writes instead of the name. No app has a crate with this one.
const PLACE: &str = "__frt";

/// An app depends on `frt`, and the crates inside of it on `frt-app`. Both can be renamed.
pub fn name() -> String {
    for package in ["frt", "frt-app"] {
        match crate_name(package) {
            Ok(FoundCrate::Name(name)) => return name,
            // Its own tests and examples.
            Ok(FoundCrate::Itself) => return package.replace('-', "_"),
            Err(_) => {}
        }
    }
    // The error of the compiler says what is missing.
    "frt".into()
}

/// Put the name into the generated code. Everything keeps its place in the source.
pub fn named(tokens: TokenStream, name: &str) -> TokenStream {
    let token = |token| match token {
        TokenTree::Ident(ident) if ident == PLACE => {
            let new = syn::parse_str::<Ident>(name);
            let mut new = new.unwrap_or_else(|_| Ident::new_raw(name, ident.span()));
            new.set_span(ident.span());
            TokenTree::Ident(new)
        }
        // Whatever the developer wrote stays as it is, because a new group knows less about its place.
        TokenTree::Group(group) if has_place(group.stream()) => {
            let mut new = Group::new(group.delimiter(), named(group.stream(), name));
            new.set_span(group.span());
            TokenTree::Group(new)
        }
        other => other,
    };
    tokens.into_iter().map(token).collect()
}

fn has_place(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Ident(ident) => ident == PLACE,
        TokenTree::Group(group) => has_place(group.stream()),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quote::quote;

    #[test]
    fn only_the_place_gets_the_name() {
        let found = named(
            quote!(::__frt::A {
                b: [::__frt::C],
                d: ::frt_app::E
            }),
            "mine",
        );
        let expected = quote!(::mine::A {
            b: [::mine::C],
            d: ::frt_app::E
        });
        assert_eq!(found.to_string(), expected.to_string());
    }
}
