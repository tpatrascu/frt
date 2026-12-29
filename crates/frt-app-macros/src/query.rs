//! `live_query!`, `query!` and `local_view!`, alone or in `queries!`.

use std::collections::BTreeSet;

use fdb_query::local::LocalTable;
use fdb_query::types::{self, DataType};
use frt_app_schema::query::{
    bind, check_named, in_window, is_only_sorted, reads, rows, with_limit,
};
use frt_app_schema::split::split;
use frt_app_schema::staged::staged;
use frt_app_schema::{
    AppSchema, Error, Extraction, KeyPart, Param, Rows, Source, Split, Staged, Test, Translated,
    Uniqueness, key,
};
use proc_macro2::TokenStream;
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::{Ident, LitStr, Path};

use crate::input::{Columns, Declaration, Kind, Queries};
use crate::names::ident;
use crate::source::{line, load, sql_error};
use crate::types::{Column, data_type, is_optional, item_type, param_type, value_type};

/// Positions of columns are bits of a `ColumnMask`.
const MAX_COLUMNS: usize = 128;
/// Rust compares tuples only up to this length.
const MAX_ORDER: usize = 12;

pub fn expand(queries: &Queries) -> syn::Result<TokenStream> {
    let loaded = load(queries.schema.as_ref())?;
    let mut result = loaded.tracking;
    let mut errors: Option<syn::Error> = None;
    let mut block = Block {
        id: &loaded.id,
        schema: &loaded.schema,
        tables: loaded.schema.tables().iter().map(Source::from).collect(),
        results: Vec::new(),
        failed: BTreeSet::new(),
    };
    let mut names = BTreeSet::new();
    for (kind, declaration) in &queries.list {
        let expanded =
            check_names(declaration, &mut names).and_then(|()| block.expand(*kind, declaration));
        match expanded {
            Ok(tokens) => result.extend(tokens),
            Err(err) => {
                block.failed.insert(table_name(&declaration.name));
                match &mut errors {
                    None => errors = Some(err),
                    Some(errors) => errors.combine(err),
                }
            }
        }
    }
    errors.map_or(Ok(result), Err)
}

/// Each query makes types with these names.
fn check_names(declaration: &Declaration, used: &mut BTreeSet<String>) -> syn::Result<()> {
    let Declaration { name, row, .. } = declaration;
    for name in [name, &key_ident(name), row] {
        if !used.insert(name.unraw().to_string()) {
            let text = format!("there are two types with the name `{name}`. Use another one");
            return Err(syn::Error::new(name.span(), text));
        }
    }
    Ok(())
}

fn key_ident(name: &Ident) -> Ident {
    format_ident!("{}Key", name.unraw(), span = name.span())
}

/// How SQL names the result of a query, unless it has quotes.
fn table_name(query: &Ident) -> String {
    query.unraw().to_string().to_ascii_lowercase()
}

/// What is known while the queries are read from the first to the last.
struct Block<'a> {
    /// Of the schema.
    id: &'a str,
    schema: &'a AppSchema,
    tables: Vec<Source>,
    /// Queries that a view can read.
    results: Vec<Source>,
    /// Queries with errors. A view that reads one is left out, because its own errors would only be
    /// confusing.
    failed: BTreeSet<String>,
}

/// What the generated code is made of.
struct Checked<'a> {
    /// Of the schema.
    id: &'a str,
    kind: Kind,
    declaration: &'a Declaration,
    query: Translated,
    /// All columns of the result.
    columns: Vec<Column>,
    /// Their names in Rust.
    names: Vec<Ident>,
    key: Vec<usize>,
    order: Vec<usize>,
    window: Option<usize>,
    split: Option<Split>,
    staged: Option<Staged>,
    sources: Vec<LocalTable>,
    /// What the compiler still has to compare.
    assertions: TokenStream,
}

impl Block<'_> {
    fn expand(&mut self, kind: Kind, declaration: &Declaration) -> syn::Result<TokenStream> {
        let sql = &declaration.sql;
        let in_sql = |err: Error| sql_error(sql, &err);
        let params = self.params(declaration)?;
        let query = Translated::new(&sql.value(), &params).map_err(in_sql)?;
        if kind != Kind::View {
            check_named(&query).map_err(in_sql)?;
        }
        let sources = self.sources(kind, declaration, &query)?;

        let to_check = match kind {
            Kind::Single => with_limit(&query).map_err(in_sql)?,
            Kind::Live | Kind::View => {
                if is_only_sorted(&query).map_err(in_sql)? {
                    return Err(only_sorted(kind, sql));
                }
                query.clone()
            }
        };
        let bound = bind(&to_check, &sources).map_err(in_sql)?;
        let columns = bound.columns().iter().map(|column| Column {
            name: column.name.clone(),
            data_type: column.data_type,
            nullable: column.nullable,
        });
        let columns: Vec<_> = columns.collect();
        let names = column_names(&columns, sql)?;
        let read = reads(&query, &sources).map_err(in_sql)?;
        let read = sources
            .iter()
            .filter(|source| read.iter().any(|name| name == source.table.name()));
        let mut checked = Checked {
            id: self.id,
            kind,
            declaration,
            query,
            columns,
            names,
            key: Vec::new(),
            order: Vec::new(),
            window: None,
            split: None,
            staged: None,
            sources: read.map(|source| source.table.clone()).collect(),
            assertions: compare_columns(declaration)?,
        };
        if kind == Kind::Single {
            let options = [&declaration.key, &declaration.order, &declaration.window];
            if let Some(option) = options.into_iter().flatten().next() {
                let text = "query! runs only once, so it has no `key:`, `order:` or `window:`. Sort \
                            with ORDER BY, or use live_query! to follow changes";
                return Err(syn::Error::new(option.span, text));
            }
            return Ok(checked.tokens());
        }
        checked.options(&sources)?;
        if kind == Kind::Live {
            let inputs: BTreeSet<_> = bound.inputs().collect();
            let mut inputs = sources
                .iter()
                .filter(|source| inputs.contains(source.table.name()));
            let large = inputs.find(|source| source.large);
            checked.live(&sources, large)?;
        }
        self.results.push(checked.result());
        Ok(checked.tokens())
    }

    fn params(&self, declaration: &Declaration) -> syn::Result<Vec<Param>> {
        let params = declaration.params.iter().map(|param| {
            let name = param.name.unraw().to_string();
            Ok(Param::new(name, param_type(&param.ty, self.schema)?))
        });
        params.collect()
    }

    /// Everything that the query can name.
    fn sources(
        &self,
        kind: Kind,
        declaration: &Declaration,
        query: &Translated,
    ) -> syn::Result<Vec<Source>> {
        let sql = &declaration.sql;
        let in_sql = |err: Error| sql_error(sql, &err);
        let mut sources = self.tables.clone();
        if kind == Kind::View {
            if let [name, ..] = &self.failed_in(query).map_err(in_sql)?[..] {
                let text = format!("it reads '{name}', which has an error itself");
                return Err(syn::Error::new(sql.span(), text));
            }
            sources = self.results.clone();
        } else if let Some(from) = declaration.from.first() {
            let text = format!(
                "`from` is only for local_view!. {} reads the tables of schema.sql",
                kind.name()
            );
            return Err(syn::Error::new_spanned(&from.query, text));
        } else if let [name, ..] = &reads(query, &self.results).map_err(in_sql)?[..]
            && self.schema.table(name).is_none()
        {
            let text = format!(
                "'{name}' is another query, and only local_view! can read it. {} reads the tables \
                 of schema.sql",
                kind.name()
            );
            return Err(syn::Error::new(sql.span(), text));
        }
        for from in &declaration.from {
            let name = table_name(last_ident(&from.query));
            if sources.iter().any(|known| known.table.name() == name) {
                let text = format!("'{name}' is already known here, so it needs no `from`");
                return Err(syn::Error::new_spanned(&from.query, text));
            }
            let mut columns = Vec::new();
            for field in &from.columns {
                let (ty, nullable) = value_type(&field.ty)?;
                let name = field.name.unraw().to_string();
                columns.push(types::ColumnDef::new(name, ty, nullable));
            }
            sources.push(Source {
                table: LocalTable::new(name, columns),
                keys: None,
                large: false,
            });
        }
        if kind == Kind::View {
            // A query often has the name of its table. A view then means the query.
            let mut tables = self.tables.clone();
            tables.retain(|table| {
                let name = table.table.name();
                sources.iter().all(|known| known.table.name() != name)
            });
            if let [name, ..] = &reads(query, &tables).map_err(in_sql)?[..] {
                let text = format!(
                    "'{name}' is a table of schema.sql, and the app does not have its rows. Write a \
                     live_query! over it, and read that one here"
                );
                return Err(syn::Error::new(sql.span(), text));
            }
        }
        Ok(sources)
    }

    /// The queries with errors that this one reads.
    fn failed_in(&self, query: &Translated) -> Result<Vec<String>, Error> {
        let failed = self.failed.iter().map(|name| Source {
            table: LocalTable::new(name.clone(), Vec::new()),
            keys: None,
            large: false,
        });
        reads(query, &failed.collect::<Vec<_>>())
    }
}

/// What a view says about other queries must be what they are.
fn compare_columns(declaration: &Declaration) -> syn::Result<TokenStream> {
    let mut assertions = TokenStream::new();
    for from in &declaration.from {
        let query = &from.query;
        let info = quote!(&<#query as ::__frt::Query>::INFO);
        let name = last_ident(query);
        let count = from.columns.len();
        let text = format!(
            "`from {name}(...)` in {} does not list all columns of {name}",
            declaration.name
        );
        let mut checks = Vec::new();
        for (position, field) in from.columns.iter().enumerate() {
            let (data_type, nullable) = value_type(&field.ty)?;
            let column = Column {
                name: field.name.unraw().to_string(),
                data_type,
                nullable,
            };
            let ty = &field.ty;
            let text = format!(
                "`from {name}(...)` in {}: column {} of {name} is not `{}: {}`",
                declaration.name,
                position + 1,
                field.name,
                quote!(#ty).to_string().replace(' ', "")
            );
            let column = column.constant();
            checks.push(quote_spanned! { field.name.span() =>
                ::core::assert!(::__frt::private::has_column(#info, #position, &#column), #text);
            });
        }
        assertions.extend(quote_spanned! { name.span() =>
            const _: () = {
                #(#checks)*
                ::core::assert!((#info).columns.len() == #count, #text);
            };
        });
    }
    Ok(assertions)
}

/// `Path::parse_mod_style` never returns an empty path.
fn last_ident(path: &Path) -> &Ident {
    &path.segments[path.segments.len() - 1].ident
}

fn only_sorted(kind: Kind, sql: &LitStr) -> syn::Error {
    let text = format!(
        "ORDER BY without LIMIT is not allowed in {}; use `order: <column>` instead. The rows on the \
         screen are sorted in the app, so that a moved row does not change all others",
        kind.name()
    );
    syn::Error::new(sql.span(), text)
}

/// Names for the functions of a row.
fn column_names(columns: &[Column], sql: &LitStr) -> syn::Result<Vec<Ident>> {
    let error = |text: String| syn::Error::new(sql.span(), text);
    let mut names: Vec<Ident> = Vec::new();
    for (no, column) in columns.iter().enumerate() {
        let name = &column.name;
        if column.data_type.is_list() {
            return Err(error(format!(
                "the column '{name}' is an array, which a row cannot have yet. Make a text of it, for \
                 example with string_agg"
            )));
        }
        let ident = ident(name, sql.span()).ok_or_else(|| {
            error(format!(
                "column {} of the result has the name '{name}', which is not possible in Rust. Give \
                 it another one with AS",
                no + 1
            ))
        })?;
        if names.contains(&ident) {
            return Err(error(format!(
                "two columns of the result have the name '{name}'. Give one another name with AS"
            )));
        }
        names.push(ident);
    }
    if columns.len() > MAX_COLUMNS {
        return Err(error(format!(
            "the result has {} columns, but only {MAX_COLUMNS} are possible",
            columns.len()
        )));
    }
    Ok(names)
}

impl Checked<'_> {
    fn column_names(&self) -> Vec<String> {
        self.columns
            .iter()
            .map(|column| column.name.clone())
            .collect()
    }

    /// The positions of columns that an option names.
    fn positions(&self, option: &Columns) -> syn::Result<Vec<usize>> {
        let mut found = Vec::new();
        for ident in &option.names {
            let name = ident.unraw().to_string();
            let error = |text: String| Err(syn::Error::new(ident.span(), text));
            let position = self.columns.iter().position(|column| column.name == name);
            let Some(position) = position else {
                let known = self.column_names().join(", ");
                return error(format!(
                    "the result has no column `{name}`, only {known}. Add it to SELECT"
                ));
            };
            if found.contains(&position) {
                return error(format!("`{name}` is there twice"));
            }
            found.push(position);
        }
        Ok(found)
    }

    /// Check `key:`, `order:` and `window:`.
    fn options(&mut self, sources: &[Source]) -> syn::Result<()> {
        let declaration = self.declaration;
        let kind = self.kind.name();
        let Some(key) = &declaration.key else {
            let text = format!(
                "{kind} needs a key, such as {} -> {} {{ key: (space, id) }}. Without one, nobody can \
                 tell whether a row was changed or replaced by another",
                declaration.name, declaration.row
            );
            return Err(syn::Error::new(declaration.name.span(), text));
        };
        self.key = self.positions(key)?;
        let unique = key::check(&self.query, sources, &self.column_names(), &self.key);
        let unique = unique.map_err(|err| syn::Error::new(key.span, err.text))?;
        if let Uniqueness::IfKeyIn { source, columns } = unique {
            let declared = declaration.from.iter();
            let query = declared
                .map(|from| &from.query)
                .find(|query| table_name(last_ident(query)) == source);
            if let Some(query) = query {
                let text = format!(
                    "`key:` in {} is not unique, because it does not contain the whole key of {}",
                    declaration.name,
                    last_ident(query)
                );
                self.assertions.extend(quote_spanned! { key.span =>
                    const _: () = ::core::assert!(
                        ::__frt::private::has_key_in(
                            &<#query as ::__frt::Query>::INFO,
                            &[#(#columns),*],
                        ),
                        #text
                    );
                });
            }
        }
        if let Some(order) = &declaration.order {
            self.order = self.positions(order)?;
            if self.order.len() > MAX_ORDER {
                let text = format!("`order:` can have at most {MAX_ORDER} columns");
                return Err(syn::Error::new(order.span, text));
            }
        }
        if let Some(window) = &declaration.window {
            if self.kind == Kind::View {
                let text = "local_view! has all its rows in memory, so it needs no `window:`";
                return Err(syn::Error::new(window.span, text));
            }
            self.window = Some(self.window_position(window)?);
        }
        Ok(())
    }

    fn window_position(&self, window: &Columns) -> syn::Result<usize> {
        let error = |text: String| Err(syn::Error::new(window.span, text));
        let [position] = self.positions(window)?[..] else {
            return error("`window:` must be exactly one column".into());
        };
        let Column {
            name,
            data_type,
            nullable,
        } = &self.columns[position];
        let is_countable = matches!(
            data_type,
            DataType::Int32 | DataType::Int64 | DataType::UInt64 | DataType::Timestamp
        );
        if !is_countable {
            return error(format!(
                "`{name}` is {}, but `window:` needs a whole number or a time",
                data_type.name()
            ));
        }
        if *nullable {
            return error(format!(
                "`{name}` can be NULL, and such rows would be in no window. Use a column that is NOT \
                 NULL, or leave these rows out with COALESCE"
            ));
        }
        if self.order.first() != Some(&position) {
            return error(format!(
                "a window is a part of the sorted list, so `order:` must begin with `{name}`"
            ));
        }
        Ok(position)
    }

    /// What only the store needs to know.
    fn live(&mut self, sources: &[Source], large: Option<&Source>) -> syn::Result<()> {
        let sql = &self.declaration.sql;
        let in_sql = |err: Error| sql_error(sql, &err);
        let tables: Vec<_> = sources.iter().map(|source| source.table.clone()).collect();
        self.split = Some(split(&self.query, &tables).map_err(in_sql)?);
        if let Some(window) = self.window {
            let names = self.column_names();
            let data_type = self.columns[window].data_type;
            let query = in_window(&self.query, sources, &names, window, data_type);
            self.query = query.map_err(in_sql)?;
            bind(&self.query, sources).map_err(in_sql)?;
            self.split = Some(split(&self.query, &tables).map_err(in_sql)?);
        } else if let Some(large) = large
            && rows(&self.query).map_err(in_sql)? == Rows::Any
        {
            let text = format!(
                "'{}' is marked as large in schema.sql, so not all rows can be loaded at once. Add \
                 `window: <column>` with the column that the list is sorted by, or a LIMIT",
                large.table.name()
            );
            return Err(syn::Error::new(self.declaration.name.span(), text));
        }
        let staged = staged(&self.query, sources, self.columns.len(), &self.key);
        self.staged = staged.map_err(in_sql)?;
        Ok(())
    }

    /// The result, for views that read it.
    fn result(&self) -> Source {
        let columns = self.columns.iter().map(|column| {
            types::ColumnDef::new(column.name.clone(), column.data_type, column.nullable)
        });
        Source {
            table: LocalTable::new(table_name(&self.declaration.name), columns.collect()),
            keys: Some(vec![self.key.clone()]),
            large: false,
        }
    }

    fn tokens(&self) -> TokenStream {
        let params = self.params();
        let row = self.row();
        let query = self.query();
        let followed = match self.kind {
            Kind::Single => {
                let name = &self.declaration.name;
                quote!(impl ::__frt::SingleQuery for #name {})
            }
            Kind::Live | Kind::View => self.followed(),
        };
        let assertions = &self.assertions;
        quote!(#params #row #query #followed #assertions)
    }

    /// The type of the query, with its parameters.
    fn params(&self) -> TokenStream {
        let Declaration {
            attrs,
            name,
            params,
            ..
        } = self.declaration;
        let names = params.iter().map(|param| &param.name);
        let types = params.iter().map(|param| &param.ty);
        let doc = attrs.is_empty().then(|| {
            let text = format!(
                "The parameters of a query. Its rows are [`{}`].",
                self.declaration.row
            );
            quote!(#[doc = #text])
        });
        quote! {
            #doc
            #(#attrs)*
            #[derive(Debug, Clone, PartialEq)]
            pub struct #name {
                #(pub #names: #types,)*
            }
        }
    }

    /// The row with a function for each column.
    fn row(&self) -> TokenStream {
        let Declaration { name, row, .. } = self.declaration;
        let names = &self.names;
        let positions = 0..names.len();
        let types: Vec<_> = self.columns.iter().map(Column::borrowed).collect();
        let doc = format!("A row of [`{name}`]. Its values stay where the store has written them.");
        let texts = self.columns.iter().map(|column| &column.name);
        let title = row.unraw().to_string();
        quote! {
            #[doc = #doc]
            #[derive(Clone, Copy)]
            pub struct #row<'a> {
                batch: &'a ::__frt::private::RecordBatch,
                row: usize,
            }

            #[allow(dead_code, non_snake_case)]
            impl<'a> #row<'a> {
                #(
                    pub fn #names(&self) -> #types {
                        let column: &'a dyn ::__frt::private::Array = self.batch.column(#positions);
                        ::__frt::FromColumn::from_array(column, self.row)
                    }
                )*
            }

            impl ::core::fmt::Debug for #row<'_> {
                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    f.debug_struct(#title)
                        #(.field(#texts, &self.#names()))*
                        .finish()
                }
            }
        }
    }

    fn query(&self) -> TokenStream {
        let Declaration {
            name, row, params, ..
        } = self.declaration;
        let info = self.info();
        let item = self.item();
        let of_window = if self.window.is_some() { 2 } else { 0 };
        let own = &self.query.params[..self.query.params.len() - of_window];
        let values = own.iter().map(|value| {
            // Parameters were found by these names, so they are here.
            let param = params
                .iter()
                .find(|param| param.name.unraw() == value.param);
            // With its type, because `ListId` could also be something else where the macro is used.
            let column = Column {
                name: String::new(),
                data_type: value.data_type,
                nullable: param.is_some_and(|param| is_optional(&param.ty)),
            };
            let ty = column.owned();
            let param = param.map(|param| &param.name);
            let field = value
                .field
                .as_deref()
                .and_then(|field| ident(field, name.span()));
            let field = field.map(|field| quote!(.#field));
            quote!(<#ty as ::__frt::ToValue>::to_value(&self.#param #field))
        });
        quote! {
            impl ::__frt::Query for #name {
                type Item<'a> = #row<'a>;

                const INFO: ::__frt::QueryInfo = #info;

                fn item(batch: &::__frt::private::RecordBatch, row: usize) -> #row<'_> {
                    #row { batch, row }
                }

                fn values(&self) -> ::std::vec::Vec<::__frt::private::Value> {
                    #item
                    ::std::vec![#(#values),*]
                }
            }
        }
    }

    /// Whoever asks the store needs the values of the parameters. So this is in the function for them.
    fn item(&self) -> TokenStream {
        let is_live = match self.kind {
            Kind::Live => true,
            Kind::Single => false,
            // The store does not know it.
            Kind::View => return TokenStream::new(),
        };
        let Self { id, query, .. } = self;
        let name = self.declaration.name.unraw().to_string();
        let line = line(self.declaration.name.span());
        let sql = query.text();
        let params = query.params.iter().map(|param| item_type(param.data_type));
        quote! {
            ::__frt::__item!(::__frt::private::Item::Query {
                is_live: #is_live,
                schema: #id,
                name: #name,
                file: ::core::file!(),
                line: #line,
                sql: #sql,
                params: &[#(#params),*],
            });
        }
    }

    fn info(&self) -> TokenStream {
        let name = self.declaration.name.unraw().to_string();
        let kind = match self.kind {
            Kind::Live => quote!(Live),
            Kind::Single => quote!(Single),
            Kind::View => quote!(View),
        };
        let sql = self.query.text();
        let params = self
            .query
            .params
            .iter()
            .map(|param| data_type(param.data_type));
        let sources = self.sources.iter().map(|source| {
            let name = source.name();
            let columns = source.columns().iter().map(|column| {
                let column = Column {
                    name: column.name.clone(),
                    data_type: column.data_type,
                    nullable: column.nullable,
                };
                column.constant()
            });
            quote!(::__frt::Source { name: #name, columns: &[#(#columns),*] })
        });
        let columns = self.columns.iter().map(Column::constant);
        let Self { key, order, .. } = self;
        let window = match self.window {
            Some(position) => quote!(::core::option::Option::Some(#position)),
            None => quote!(::core::option::Option::None),
        };
        let conditions = match &self.split {
            Some(split) if split.extraction == Extraction::Filter => {
                let conditions = split.conditions.iter().map(|condition| {
                    let (column, test) = (&condition.column, test(&condition.test));
                    quote!(::__frt::Condition { column: #column, test: ::__frt::Test::#test })
                });
                quote!(::core::option::Option::Some(&[#(#conditions),*]))
            }
            _ => quote!(::core::option::Option::None),
        };
        let staged = match &self.staged {
            Some(Staged {
                table,
                columns,
                key,
            }) => {
                let columns = columns.iter().map(|column| match column {
                    Some(no) => quote!(::core::option::Option::Some(#no)),
                    None => quote!(::core::option::Option::None),
                });
                let key = key.iter().map(|part| match part {
                    KeyPart::Column(no) => quote!(::__frt::KeyPart::Column(#no)),
                    KeyPart::Param(no) => quote!(::__frt::KeyPart::Param(#no)),
                });
                quote! {
                    ::core::option::Option::Some(::__frt::StagedColumns {
                        table: #table,
                        columns: &[#(#columns),*],
                        key: &[#(#key),*],
                    })
                }
            }
            None => quote!(::core::option::Option::None),
        };
        quote! {
            ::__frt::QueryInfo {
                name: #name,
                kind: ::__frt::QueryKind::#kind,
                sql: #sql,
                params: &[#(#params),*],
                sources: &[#(#sources),*],
                columns: &[#(#columns),*],
                key: &[#(#key),*],
                order: &[#(#order),*],
                window: #window,
                conditions: #conditions,
                staged: #staged,
            }
        }
    }

    /// What a `LiveTable` needs: the key and the order.
    fn followed(&self) -> TokenStream {
        let Declaration { name, row, .. } = self.declaration;
        let ident = key_ident(name);
        let columns: Vec<_> = self.key.iter().map(|&no| &self.columns[no]).collect();
        let names: Vec<_> = self.key.iter().map(|&no| &self.names[no]).collect();
        let types = columns.iter().map(|column| column.sorted());
        let positions = &self.key;
        let copy = (columns.iter().all(|column| column.is_copy())).then(|| quote!(, Copy));
        let doc = format!("Finds a row of [`{name}`].");
        let order = self.order.iter().map(|&no| self.columns[no].sorted());
        let order_positions = &self.order;
        let marker = match (self.kind, self.window) {
            (Kind::View, _) => quote!(impl ::__frt::ViewQuery for #name {}),
            (_, None) => quote!(impl ::__frt::LiveQuery for #name {}),
            (_, Some(window)) => {
                let ty = self.columns[window].sorted();
                quote! {
                    impl ::__frt::WindowRow for #name {
                        type Window = #ty;

                        fn window_of(order: &Self::OrderKey) -> #ty {
                            order.0
                        }
                    }

                    impl ::__frt::WindowedQuery for #name {
                        fn values_in(
                            &self,
                            range: ::__frt::WindowRange<#ty>,
                        ) -> ::std::vec::Vec<::__frt::private::Value> {
                            let mut values = ::__frt::Query::values(self);
                            values.push(::__frt::ToValue::to_value(&range.low));
                            values.push(::__frt::ToValue::to_value(&range.high));
                            values
                        }
                    }
                }
            }
        };
        quote! {
            #[doc = #doc]
            #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash #copy)]
            pub struct #ident {
                #(pub #names: #types,)*
            }

            impl ::__frt::ToRowKeyId for #ident {
                fn to_row_key_id(&self) -> ::__frt::RowKeyId {
                    ::__frt::RowKeyId::Values(::std::vec![
                        #(::__frt::private::OrdAny(::__frt::ToValue::to_value(&self.#names))),*
                    ])
                }
            }

            impl ::__frt::Row for #name {
                type Key = #ident;
                type OrderKey = (#(#order,)*);
                type Borrowed<'a> = #row<'a>;

                const COLUMNS: &'static [::__frt::Column] = <Self as ::__frt::Query>::INFO.columns;

                fn borrow(batch: &::__frt::private::RecordBatch, row: usize) -> #row<'_> {
                    #row { batch, row }
                }

                #[allow(unused_variables)]
                fn key_at(batch: &::__frt::private::RecordBatch, row: usize) -> #ident {
                    #ident {
                        #(#names: ::__frt::FromColumn::from_array(batch.column(#positions), row),)*
                    }
                }

                #[allow(unused_variables, clippy::unused_unit)]
                fn order_key_at(
                    batch: &::__frt::private::RecordBatch,
                    row: usize,
                ) -> Self::OrderKey {
                    (#(::__frt::FromColumn::from_array(batch.column(#order_positions), row),)*)
                }
            }

            #marker
        }
    }
}

fn test(test: &Test) -> TokenStream {
    match test {
        Test::Equals(no) => quote!(Equals(#no)),
        Test::In(list) => quote!(In(&[#(#list),*])),
        Test::Between(low, high) => quote!(Between(#low, #high)),
        Test::Less(no) => quote!(Less(#no)),
        Test::LessOrEqual(no) => quote!(LessOrEqual(#no)),
        Test::Greater(no) => quote!(Greater(#no)),
        Test::GreaterOrEqual(no) => quote!(GreaterOrEqual(#no)),
    }
}
