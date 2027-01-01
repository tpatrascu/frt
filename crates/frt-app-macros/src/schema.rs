//! `schema!`: types for the keys and rows of each table, and functions to change them.

use std::collections::HashMap;

use fdb_query::types::{DataType, Value};
use frt_app_schema::{AppSchema, ColumnDef, TableDef};
use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Ident, LitStr};

use crate::names::{TableNames, ident};
use crate::source::load;
use crate::types::{Column, item_type};

/// The trait with a function for each table.
const TABLES: &str = "Tables";

pub fn expand(path: &LitStr) -> syn::Result<TokenStream> {
    let loaded = load(Some(path))?;
    let types = all_types(&loaded.schema, &loaded.id, path.span())?;
    let id = &loaded.id;
    Ok(quote! {
        /// The `schema.sql` of the app. A test makes its stores from it.
        #[allow(dead_code)]
        pub const SCHEMA: ::__frt::Schema = ::__frt::Schema {
            path: #path,
            id: #id,
            text: ::core::include_str!(
                ::core::concat!(::core::env!("CARGO_MANIFEST_DIR"), "/", #path)
            ),
            tables: TABLES,
        };

        #types
    })
}

/// `span` is the place for errors.
pub fn all_types(schema: &AppSchema, id: &str, span: Span) -> syn::Result<TokenStream> {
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
        types.extend(table_types(id, table, &names).map_err(error)?);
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

/// Says in the program what the code around it does with columns.
struct Marks<'a> {
    /// Of the schema.
    id: &'a str,
    table: &'a str,
}

impl Marks<'_> {
    fn columns<'a>(
        &self,
        action: &str,
        columns: impl IntoIterator<Item = &'a Field<'a>>,
    ) -> TokenStream {
        let Self { id, table } = self;
        let action = Ident::new(action, Span::call_site());
        let columns = columns.into_iter().map(|field| &field.def.name);
        quote! {
            ::__frt::__item!(::__frt::private::Item::Columns {
                action: ::__frt::private::Action::#action,
                schema: #id,
                table: #table,
                columns: &[#(#columns),*],
            });
        }
    }

    fn delete(&self) -> TokenStream {
        let Self { id, table } = self;
        quote! {
            ::__frt::__item!(::__frt::private::Item::Delete { schema: #id, table: #table });
        }
    }

    fn row(&self, def: &TableDef) -> TokenStream {
        let Self { id, table } = self;
        let names = def.columns.iter().map(|column| &column.name);
        let types = def.columns.iter().map(|column| item_type(column.data_type));
        let key = def.key.iter().map(|&no| no as u32);
        quote! {
            ::__frt::__item!(::__frt::private::Item::Row {
                schema: #id,
                table: #table,
                columns: &[#((#names, #types)),*],
                key: &[#(#key),*],
            });
        }
    }
}

fn table_types(id: &str, table: &TableDef, names: &TableNames) -> Result<TokenStream, String> {
    let marks = Marks {
        id,
        table: &table.name,
    };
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
    let key = key(table, names, &fields, &marks);
    let new = new(table, names, &fields, &marks)?;
    let saved = saved(table, names, &fields, &marks);
    let change = change(table, names, &fields, &marks);
    let access = access(table, names, &fields, &marks);
    Ok(quote!(#key #new #saved #change #access))
}

fn key(
    table: &TableDef,
    names: &TableNames,
    fields: &[Field<'_>],
    marks: &Marks<'_>,
) -> TokenStream {
    let (row, check) = (marks.row(table), marks.columns("Update", []));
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

            fn mark_row() {
                #row
            }

            fn mark_check() {
                #check
            }
        }
    }
}

/// A variable that no name from `schema.sql` can hide.
fn local(name: &str) -> Ident {
    Ident::new(name, Span::mixed_site())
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

fn new(
    table: &TableDef,
    names: &TableNames,
    fields: &[Field<'_>],
    marks: &Marks<'_>,
) -> Result<TokenStream, String> {
    let ident = &names.new;
    let has_default =
        |field: &&Field<'_>| !field.is_key && (field.def.nullable || field.def.default.is_some());
    let defaults = fields.iter().map(|field| {
        // The place of an argument gets its value afterwards.
        let default = field.def.default.as_ref().filter(|_| !field.is_key);
        literal(default.unwrap_or(&Value::Null))
    });
    let set = |field: &Field<'_>| {
        let (position, owned) = (field.position, field.column.owned());
        let (argument, value) = argument(field);
        // The names of the arguments come from the columns. With their own span, `row` and `value` are
        // others, even if a column is called like that.
        let (row, given) = (local("row"), local("value"));
        let set = quote! {
            #row.set(#position, ::__frt::ToValue::to_value(&{
                let #given: #owned = #value;
                #given
            }));
        };
        (argument, set)
    };
    let required: Vec<_> = fields.iter().filter(|field| !has_default(field)).collect();
    let (arguments, values): (Vec<_>, Vec<_>) = required.iter().map(|field| set(field)).unzip();
    let required = marks.columns("Insert", required);
    let (row, mut functions) = (local("row"), TokenStream::new());
    for field in fields.iter().filter(has_default) {
        let name = &field.name;
        if name == "new" {
            return Err(format!(
                "the column 'new' in '{}' would get the same function as `{ident}::new`. Use \
                 another name",
                table.name
            ));
        }
        let (argument, value) = set(field);
        let mark = marks.columns("Insert", [field]);
        functions.extend(quote! {
            #[must_use]
            pub fn #name(self, #argument) -> Self {
                #mark
                let mut #row = self.0;
                #value
                Self(#row)
            }
        });
    }
    let doc = format!(
        "A new row for the table `{}`. [`new`](Self::new) asks for the columns without a default, and \
         each other function sets one of the others.",
        table.name
    );
    Ok(quote! {
        #[doc = #doc]
        #[derive(Debug, Clone, PartialEq)]
        pub struct #ident(::__frt::NewRow);

        #[allow(dead_code, clippy::too_many_arguments)]
        impl #ident {
            /// The other columns get their default from `schema.sql`, or `None`.
            pub fn new(#(#arguments),*) -> Self {
                #required
                let mut #row = ::__frt::NewRow::new(::std::vec![#(#defaults),*]);
                #(#values)*
                Self(#row)
            }

            #functions
        }
    })
}

/// The value of a `DEFAULT`.
fn literal(value: &Value) -> TokenStream {
    let value = match value {
        Value::Null => quote!(Null),
        Value::Bool(value) => quote!(Bool(#value)),
        Value::Int32(value) => quote!(Int32(#value)),
        Value::Int64(value) => quote!(Int64(#value)),
        Value::UInt64(value) => quote!(UInt64(#value)),
        // Also infinite ones and `NaN`, which have no literal.
        Value::Float32(value) => {
            let bits = value.to_bits();
            quote!(Float32(f32::from_bits(#bits)))
        }
        Value::Float64(value) => {
            let bits = value.to_bits();
            quote!(Float64(f64::from_bits(#bits)))
        }
        Value::Timestamp(value) => quote!(Timestamp(#value)),
        Value::VarChar(value) => quote!(VarChar(::core::convert::Into::into(#value))),
        Value::VarBytes(value) => {
            quote!(VarBytes(::core::convert::Into::into(
                ::std::vec![#(#value),*]
            )))
        }
        Value::List { .. } => unreachable!("no column of a table is an array"),
    };
    quote!(::__frt::private::Value::#value)
}

fn saved(
    table: &TableDef,
    names: &TableNames,
    fields: &[Field<'_>],
    marks: &Marks<'_>,
) -> TokenStream {
    let ident = &names.saved;
    let functions = fields.iter().map(|field| {
        let (name, ty, position) = (&field.name, field.column.borrowed(), field.position);
        // Whoever knows a row can read its key.
        let mark = (!field.is_key).then(|| marks.columns("Read", [field]));
        // The value lives as long as the borrow of `self`, which has no name in the rest.
        quote! {
            pub fn #name<'a>(&'a self) -> #ty {
                #mark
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

fn change(
    table: &TableDef,
    names: &TableNames,
    fields: &[Field<'_>],
    marks: &Marks<'_>,
) -> TokenStream {
    let ident = &names.change;
    let functions = fields.iter().filter(|field| !field.is_key).map(|field| {
        let (name, position, owned) = (&field.name, field.position, field.column.owned());
        let (argument, value) = argument(field);
        let mark = marks.columns("Update", [field]);
        quote! {
            pub fn #name(&mut self, #argument) {
                #mark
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

fn access(
    table: &TableDef,
    names: &TableNames,
    fields: &[Field<'_>],
    marks: &Marks<'_>,
) -> TokenStream {
    let TableNames {
        access,
        key,
        new,
        saved,
        change,
        counters,
        ..
    } = names;
    let delete = marks.delete();
    // The store adds only to whole numbers, and never changes a key.
    let is_counter = |field: &&Field<'_>| {
        let is_whole = matches!(
            field.def.data_type,
            DataType::Int32 | DataType::Int64 | DataType::UInt64
        );
        is_whole && !field.is_key
    };
    let counted: Vec<_> = fields.iter().filter(is_counter).collect();
    let count = counted.iter().map(|field| {
        let (name, position) = (&field.name, field.position);
        let mark = marks.columns("Update", [*field]);
        quote! {
            pub fn #name(&self) -> ::__frt::Counter {
                #mark
                ::__frt::Counter(#position)
            }
        }
    });
    let add = (!counted.is_empty()).then(|| {
        let doc = format!(
            "The columns of the table `{}` with whole numbers.",
            table.name
        );
        let example = counted[0].name.to_string();
        let example = format!("Add to a whole number, for example with `|t| t.{example}()`. ");
        let definition = quote! {
            #[doc = #doc]
            #[derive(Debug, Clone, Copy)]
            #[allow(dead_code)]
            pub struct #counters(());

            #[allow(dead_code)]
            impl #counters {
                #(#count)*
            }
        };
        let function = quote! {
            #[doc = #example]
            /// This never conflicts with changes from elsewhere.
            pub fn add(
                &mut self,
                id: #key,
                column: impl ::core::ops::FnOnce(&#counters) -> ::__frt::Counter,
                amount: i64,
            ) -> ::core::result::Result<(), S::Error> {
                let column = column(&#counters(()));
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
                <#key as ::__frt::TableKey>::mark_row();
                let row = self.staging.get(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                )?;
                ::core::result::Result::Ok(#saved(row))
            }

            pub fn insert(&mut self, row: #new) -> ::core::result::Result<(), S::Error> {
                self.staging.insert(&<#key as ::__frt::TableKey>::TABLE, row.0)
            }

            #update

            #add

            pub fn delete(&mut self, id: #key) -> ::core::result::Result<(), S::Error> {
                #delete
                self.staging.delete(
                    &<#key as ::__frt::TableKey>::TABLE,
                    ::__frt::TableKey::values(&id),
                )
            }
        }
    }
}
