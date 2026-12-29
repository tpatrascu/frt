//! Types of SQL in Rust.

use fdb_query::types::DataType;
use frt_app_schema::{AppSchema, ParamType};
use proc_macro2::TokenStream;
use quote::quote;
use syn::{GenericArgument, PathArguments, Type};

use crate::names::key_name;

/// What the generated code needs to describe a column.
pub struct Column {
    pub name: String,
    pub data_type: DataType,
    pub nullable: bool,
}

impl Column {
    /// The type with its own memory, such as `String`.
    pub fn owned(&self) -> TokenStream {
        optional(owned(self.data_type), self.nullable)
    }

    /// The type that borrows from a row, such as `&'a str`.
    pub fn borrowed(&self) -> TokenStream {
        let ty = match self.data_type {
            DataType::VarChar => quote!(&'a str),
            DataType::VarBytes => quote!(&'a [u8]),
            other => owned(other),
        };
        optional(ty, self.nullable)
    }

    /// The type with a complete order, as a key and `order:` need it.
    pub fn sorted(&self) -> TokenStream {
        let ty = self.owned();
        match self.nullable || self.is_float() {
            true => quote!(::__frt::OrdValue<#ty>),
            false => ty,
        }
    }

    pub fn is_float(&self) -> bool {
        matches!(self.data_type, DataType::Float32 | DataType::Float64)
    }

    /// Whether all its values can be copied without taking memory.
    pub fn is_copy(&self) -> bool {
        !self.data_type.is_varlen()
    }

    /// The constant that describes it.
    pub fn constant(&self) -> TokenStream {
        let Self { name, nullable, .. } = self;
        let data_type = data_type(self.data_type);
        quote! {
            ::__frt::Column { name: #name, data_type: #data_type, nullable: #nullable }
        }
    }
}

fn optional(ty: TokenStream, nullable: bool) -> TokenStream {
    match nullable {
        true => quote!(::core::option::Option<#ty>),
        false => ty,
    }
}

/// The type of a value in the code of a command.
pub fn rust_type(data_type: DataType, nullable: bool) -> TokenStream {
    optional(owned(data_type), nullable)
}

fn owned(data_type: DataType) -> TokenStream {
    match data_type {
        DataType::Bool => quote!(bool),
        DataType::Int32 => quote!(i32),
        DataType::Int64 => quote!(i64),
        DataType::UInt64 => quote!(u64),
        DataType::Float32 => quote!(f32),
        DataType::Float64 => quote!(f64),
        DataType::Timestamp => quote!(::__frt::Timestamp),
        DataType::VarChar => quote!(::std::string::String),
        DataType::VarBytes => quote!(::std::vec::Vec<u8>),
        DataType::List { .. } => unreachable!("arrays are refused before"),
    }
}

pub fn data_type(data_type: DataType) -> TokenStream {
    let name = match data_type {
        DataType::Bool => quote!(Bool),
        DataType::Int32 => quote!(Int32),
        DataType::Int64 => quote!(Int64),
        DataType::UInt64 => quote!(UInt64),
        DataType::Float32 => quote!(Float32),
        DataType::Float64 => quote!(Float64),
        DataType::Timestamp => quote!(Timestamp),
        DataType::VarChar => quote!(VarChar),
        DataType::VarBytes => quote!(VarBytes),
        DataType::List { .. } => unreachable!("arrays are refused before"),
    };
    quote!(::__frt::private::DataType::#name)
}

/// The same type in an item, see `frt_items`.
pub fn item_type(data_type: DataType) -> TokenStream {
    let name = match data_type {
        DataType::Bool => quote!(Bool),
        DataType::Int32 => quote!(Int32),
        DataType::Int64 => quote!(Int64),
        DataType::UInt64 => quote!(UInt64),
        DataType::Float32 => quote!(Float32),
        DataType::Float64 => quote!(Float64),
        DataType::Timestamp => quote!(Timestamp),
        DataType::VarChar => quote!(Text),
        DataType::VarBytes => quote!(Bytes),
        DataType::List { .. } => unreachable!("arrays are refused before"),
    };
    quote!(::__frt::private::Type::#name)
}

/// The types that a developer can write.
const KNOWN: &str = "bool, i32, i64, u64, f32, f64, String, Vec<u8> and Timestamp";

/// `u64` or `Option<u64>`, and whether it is an `Option`.
pub fn value_type(ty: &Type) -> syn::Result<(DataType, bool)> {
    if let Some(found) = simple_type(ty) {
        return Ok((found, false));
    }
    if let Some(("Option", Some(inner))) = parts(ty).as_ref().map(|(name, ty)| (name.as_str(), *ty))
        && let Some(found) = simple_type(inner)
    {
        return Ok((found, true));
    }
    Err(unknown(ty, ""))
}

pub fn is_optional(ty: &Type) -> bool {
    value_type(ty).is_ok_and(|(_, optional)| optional)
}

/// The type of a parameter: a value, or the key of a table such as `ListId`.
pub fn param_type(ty: &Type, schema: &AppSchema) -> syn::Result<ParamType> {
    let name = parts(ty).filter(|(_, inner)| inner.is_none());
    if let Some((name, _)) = &name
        && let Some(table) = schema
            .tables()
            .iter()
            .find(|table| key_name(&table.name) == *name)
    {
        return Ok(table.key_type());
    }
    let keys = schema.tables().iter().map(|table| {
        let (key, table) = (key_name(&table.name), &table.name);
        format!("{key} for '{table}'")
    });
    let keys = keys.collect::<Vec<_>>().join(", ");
    let hint = format!(", and the keys of the tables: {keys}");
    let (found, _) = value_type(ty).map_err(|_| unknown(ty, &hint))?;
    Ok(ParamType::Value(found))
}

fn unknown(ty: &Type, more: &str) -> syn::Error {
    let hint = match ty {
        Type::Reference(_) => ". A reference is not possible here, so use String instead of &str",
        _ => "",
    };
    let text = format!(
        "this type is not known here{hint}. Possible are {KNOWN}, each also as Option{more}"
    );
    syn::Error::new_spanned(ty, text)
}

fn simple_type(ty: &Type) -> Option<DataType> {
    let (name, inner) = parts(ty)?;
    Some(match (name.as_str(), inner) {
        ("bool", None) => DataType::Bool,
        ("i32", None) => DataType::Int32,
        ("i64", None) => DataType::Int64,
        ("u64", None) => DataType::UInt64,
        ("f32", None) => DataType::Float32,
        ("f64", None) => DataType::Float64,
        ("Timestamp", None) => DataType::Timestamp,
        ("String", None) => DataType::VarChar,
        ("Vec", Some(inner)) => match parts(inner)? {
            (name, None) if name == "u8" => DataType::VarBytes,
            _ => return None,
        },
        _ => return None,
    })
}

/// The last name of a type, and the type in its `<...>`.
fn parts(ty: &Type) -> Option<(String, Option<&Type>)> {
    let ty = match ty {
        // A type from a `macro_rules!` is in an invisible group.
        Type::Group(group) => return parts(&group.elem),
        Type::Path(path) if path.qself.is_none() => path,
        _ => return None,
    };
    let last = ty.path.segments.last()?;
    let inner = match &last.arguments {
        PathArguments::None => None,
        PathArguments::AngleBracketed(list) => match list.args.first() {
            Some(GenericArgument::Type(ty)) if list.args.len() == 1 => Some(ty),
            _ => return None,
        },
        PathArguments::Parenthesized(_) => return None,
    };
    Some((last.ident.to_string(), inner))
}
