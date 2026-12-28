//! `#[frt::app]`: the function that describes an app becomes its start.

use proc_macro2::TokenStream;
use quote::quote;
use syn::ItemFn;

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
    Ok(quote! {
        #function

        fn main() -> ::std::process::ExitCode {
            ::__frt::run(#name)
        }
    })
}
