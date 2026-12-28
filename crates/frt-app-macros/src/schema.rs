//! `schema!`: types for the keys and rows of each table, and functions to change them.

use std::collections::HashMap;

use fdb_query::types::{DataType, Value};
use frt_app_schema::{AppSchema, ColumnDef, TableDef};
use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote};
use syn::{Ident, LitStr};

use crate::names::{TableNames, ident};
use crate::source::load;
use crate::types::Column;

/// The trait with a function for each table.
const TABLES: &str = "Tables";

pub fn expand(path: &LitStr) -> syn::Result<TokenStream> {
    let loaded = load(Some(path))?;
    let types = all_types(&loaded.schema, path.span())?;
    Ok(quote! {
        /// The `schema.sql` of the app. A test makes its stores from it.
        #[allow(dead_code)]
        pub const SCHEMA: ::__frt::Schema = ::__frt::Schema {
            path: #path,
            text: ::core::include_str!(
                ::core::concat!(::core::env!("CARGO_MANIFEST_DIR"), "/", #path)
            ),
            tables: TABLES,
        };

        #types
    })
}

/// `span` is the place for errors.
pub fn all_types(schema: &AppSchema, span: Span) -> syn::Result<TokenStream> {
    let error = |text: String| syn::Error::new(span, text);
    // Other errors would only show in the generated code.
    let mut used = HashMap::from([(TABLES.to_owned(), "the trait for all tables".to_owned())]);
    let mut keys = Vec::new();
    let mut functions = TokenStream::new();
    let mut implementations = TokenStream::new();
    let mut types = TokenStream::new();
    for table in schema.tables() {
        let name = &table.name;
        let names = TableNames::new(name, span).ok_or_else(|| {
            error(format!(
                "Rust cannot have the name of the table '{name}'. Use another one"
            ))
        })?;
        for ty in names.types() {
            if let Some(other) = used.insert(ty.to_string(), format!("the table '{name}'")) {
                return Err(error(format!(
                    "the table '{name}' and {other} would both get the type `{ty}`. Rename one"
                )));
            }
        }
        let TableNames {
            function, access, ..
        } = &names;
        let doc = format!("Rows of the table `{name}`.");
        functions.extend(quote! {
            #[doc = #doc]
            fn #function(&mut self) -> #access<'_, Self>;
        });
        implementations.extend(quote! {
            fn #function(&mut self) -> #access<'_, Self> {
                #access { staging: self }
            }
        });
        types.extend(table_types(table, &names).map_err(error)?);
        keys.push(names.key);
    }
    let tables = Ident::new(TABLES, Span::call_site());
    Ok(quote! {
        /// The tables of the app. A staging area has them if this trait is in scope.
        #[allow(dead_code, non_snake_case)]
        pub trait #tables: ::__frt::Staging {
            #functions
        }

        impl<S: ::__frt::Staging> #tables for S {
            #implementations
        }

        /// All tables, for the installation of the app.
        #[allow(dead_code)]
        pub const TABLES: &[::__frt::TableInfo] = &[#(<#keys as ::__frt::TableKey>::TABLE),*];

        #types
    })
}

/// A column with its names in the generated code.
struct Field<'a> {
    def: &'a ColumnDef,
    column: Column,
    position: usize,
    name: Ident,
    is_key: bool,
}

fn table_types(table: &TableDef, names: &TableNames) -> Result<TokenStream, String> {
    let mut fields = Vec::new();
    for (position, def) in table.columns.iter().enumerate() {
        let name = ident(&def.name, Span::call_site()).ok_or_else(|| {
            format!(
                "Rust cannot have the name of the column '{}' in '{}'. Use another one",
                def.name, table.name
            )
        })?;
        fields.push(Field {
            def,
            column: Column {
                name: def.name.clone(),
                data_type: def.data_type,
                nullable: def.nullable,
            },
            position,
            name,
            is_key: table.key.contains(&position),
        });
    }
    let key = key(table, names, &fields);
    let new = new(table, names, &fields);
    let saved = saved(table, names, &fields);
    let change = change(table, names, &fields);
    let access = access(table, names, &fields);
    Ok(quote!(#key #new #saved #change #access))
}

fn key(table: &TableDef, names: &TableNames, fields: &[Field<'_>]) -> TokenStream {
    let key: Vec<_> = table.key.iter().map(|&no| &fields[no]).collect();
    let columns = fields.iter().map(|field| field.column.constant());
    let (ident, name, positions) = (&names.key, &table.name, &table.key);
    let field_names: Vec<_> = key.iter().map(|field| &field.name).collect();
    let types = key.iter().map(|field| field.column.owned());
    let mut derives = quote!(Debug, Clone, PartialEq, PartialOrd);
    if key.iter().all(|field| field.column.is_copy()) {
        derives.extend(quote!(, Copy));
    }
    if !key.iter().any(|field| field.column.is_float()) {
        derives.extend(quote!(, Eq, Ord, Hash));
    }
    let doc = format!("The primary key of the table `{name}`.");
    quote! {
        #[doc = #doc]
        #[derive(#derives)]
        pub struct #ident {
            #(pub #field_names: #types,)*
        }

        impl ::__frt::TableKey for #ident {
            const TABLE: ::__frt::TableInfo = ::__frt::TableInfo {
                name: #name,
                columns: &[#(#columns),*],
                key: &[#(#positions),*],
            };

            fn values(&self) -> ::std::vec::Vec<::__frt::private::Value> {
                ::std::vec![#(::__frt::ToValue::to_value(&self.#field_names)),*]
            }
        }
    }
}

/// A parameter and its conversion. Text can also be a `&str`.
fn argument(field: &Field<'_>) -> (TokenStream, TokenStream) {
    let (name, owned) = (&field.name, field.column.owned());
    match field.column.is_copy() || field.column.nullable {
        true => (quote!(#name: #owned), quote!(#name)),
        false => (
            quote!(#name: impl ::core::convert::Into<#owned>),
            quote!(#name.into()),
        ),
    }
}

fn new(table: &TableDef, names: &TableNames, fields: &[Field<'_>]) -> TokenStream {
    let ident = &names.new;
    let field_names: Vec<_> = fields.iter().map(|field| &field.name).collect();
    let types = fields.iter().map(|field| field.column.owned());
    let mut arguments = Vec::new();
    let values: Vec<_> = (fields.iter())
        .map(|field| {
            let has_default = !field.is_key && (field.def.nullable || field.def.default.is_some());
            if has_default {
                let default = field.def.default.as_ref().unwrap_or(&Value::Null);
                return literal(default, field.def.nullable);
            }
            let (argument, value) = argument(field);
            arguments.push(argument);
            value
        })
        .collect();
    let doc = format!("A new row for the table `{}`.", table.name);
    quote! {
        #[doc = #doc]
        #[derive(Debug, Clone, PartialEq)]
        pub struct #ident {
            #(pub #field_names: #types,)*
        }

        #[allow(dead_code, clippy::too_many_arguments)]
        impl #ident {
            /// The other columns get their default from `schema.sql`, or `None`.
            pub fn new(#(#arguments),*) -> Self {
                Self { #(#field_names: #values,)* }
            }
        }
    }
}

/// The value of a `DEFAULT` in Rust.
fn literal(value: &Value, nullable: bool) -> TokenStream {
    let value = match value {
        Value::Null => return quote!(::core::option::Option::None),
        Value::Bool(value) => quote!(#value),
        Value::Int32(value) => quote!(#value),
        Value::Int64(value) => quote!(#value),
        Value::UInt64(value) => quote!(#value),
        // Also infinite ones and `NaN`, which have no literal.
        Value::Float32(value) => {
            let bits = value.to_bits();
            quote!(f32::from_bits(#bits))
        }
        Value::Float64(value) => {
            let bits = value.to_bits();
            quote!(f64::from_bits(#bits))
        }
        Value::Timestamp(value) => quote!(::__frt::Timestamp(#value)),
        Value::VarChar(value) => quote!(::std::string::String::from(#value)),
        Value::VarBytes(value) => quote!(::std::vec::Vec::<u8>::from([#(#value),*])),
        Value::List { .. } => unreachable!("no column of a table is an array"),
    };
    match nullable {
        true => quote!(::core::option::Option::Some(#value)),
        false => value,
    }
}

fn saved(table: &TableDef, names: &TableNames, fields: &[Field<'_>]) -> TokenStream {
    let ident = &names.saved;
    let functions = fields.iter().map(|field| {
        let (name, ty, position) = (&field.name, field.column.borrowed(), field.position);
        // The value lives as long as the borrow of `self`, which has no name in the rest.
        quote! {
            pub fn #name<'a>(&'a self) -> #ty {
                ::__frt::private::read(&self.0, #position)
            }
        }
    });
    let doc = format!(
        "A row of the table `{}`. What a command reads here becomes a condition for its changes.",
        table.name
    );
    quote! {
        #[doc = #doc]
        #[derive(Debug, Clone)]
        pub struct #ident<R>(R);

        #[allow(dead_code, clippy::needless_lifetimes)]
        impl<R: ::__frt::SavedRow> #ident<R> {
            #(#functions)*
        }
    }
}

fn change(table: &TableDef, names: &TableNames, fields: &[Field<'_>]) -> TokenStream {
    let ident = &names.change;
    let functions = fields.iter().filter(|field| !field.is_key).map(|field| {
        let (name, position, owned) = (&field.name, field.position, field.column.owned());
        let (argument, value) = argument(field);
        quote! {
            pub fn #name(&mut self, #argument) {
                let value: #owned = #value;
                self.0.set(#position, ::__frt::ToValue::to_value(&value));
            }
        }
    });
    let doc = format!(
        "New values for a row of the table `{}`. Each function sets a column.",
        table.name
    );
    quote! {
        #[doc = #doc]
        #[derive(Debug, Clone, PartialEq, Default)]
        pub struct #ident(::__frt::NewValues);

        #[allow(dead_code)]
        impl #ident {
            #(#functions)*
        }
    }
}

fn access(table: &TableDef, names: &TableNames, fields: &[Field<'_>]) -> TokenStream {
    let TableNames {
        access,
        key,
        new,
        saved,
        change,
        counters,
        ..
    } = names;
    let field_names = fields.iter().map(|field| &field.name);
    // The store adds only to whole numbers, and never changes a key.
    let is_counter = |field: &&Field<'_>| {
        let is_whole = matches!(
            field.def.data_type,
            DataType::Int32 | DataType::Int64 | DataType::UInt64
        );
        is_whole && !field.is_key
    };
    let counted: Vec<_> = fields.iter().filter(is_counter).collect();
    let counter_names: Vec<_> = counted.iter().map(|field| &field.name).collect();
    let positions = counted.iter().map(|field| field.position);
    let add = (!counted.is_empty()).then(|| {
        let doc = format!(
            "The columns of the table `{}` with whole numbers.",
            table.name
        );
        let example = counter_names[0].to_string();
        let example = format!("Add to a whole number, for example with `|t| t.{example}`. ");
        let types = format_ident!("Counter");
        let definition = quote! {
            #[doc = #doc]
            #[derive(Debug, Clone, Copy)]
            #[allow(dead_code)]
            pub struct #counters {
                #(pub #counter_names: ::__frt::#types,)*
            }
        };
        let function = quote! {
            #[doc = #example]
            /// This never conflicts with changes from elsewhere.
            pub fn add(
                &mut self,
                id: #key,
                column: impl ::core::ops::FnOnce(&#counters) -> ::__frt::#types,
                amount: i64,
            ) -> ::core::result::Result<(), S::Error> {
                let column = column(&#counters {
                    #(#counter_names: ::__frt::#types(#positions),)*
                });
                self.staging.add(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                    column.0,
                    amount,
                )
            }
        };
        (definition, function)
    });
    let (definition, add) = add.unzip();
    let update = fields.iter().any(|field| !field.is_key).then(|| {
        quote! {
            /// Set some columns, for example with `|t| t.title("New")`.
            pub fn update(
                &mut self,
                id: #key,
                set: impl ::core::ops::FnOnce(&mut #change),
            ) -> ::core::result::Result<(), S::Error> {
                let mut change = #change::default();
                set(&mut change);
                self.staging.update(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                    change.0,
                )
            }
        }
    });
    let doc = format!("Reads and changes rows of the table `{}`.", table.name);
    quote! {
        #definition

        #[doc = #doc]
        pub struct #access<'a, S: ?Sized> {
            staging: &'a mut S,
        }

        #[allow(dead_code)]
        impl<S: ::__frt::Staging + ?Sized> #access<'_, S> {
            /// The saved row, with staged changes on top. Fails if there is none.
            pub fn get(&mut self, id: #key) -> ::core::result::Result<#saved<S::Row>, S::Error> {
                let row = self.staging.get(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                )?;
                ::core::result::Result::Ok(#saved(row))
            }

            pub fn insert(&mut self, row: #new) -> ::core::result::Result<(), S::Error> {
                let values = ::std::vec![#(::__frt::ToValue::to_value(&row.#field_names)),*];
                self.staging.insert(&<#key as ::__frt::TableKey>::TABLE, values)
            }

            #update

            #add

            pub fn delete(&mut self, id: #key) -> ::core::result::Result<(), S::Error> {
                self.staging.delete(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                )
            }
        }
    }
}
