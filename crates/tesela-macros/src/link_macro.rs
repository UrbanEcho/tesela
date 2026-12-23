//! `#[derive(Link)]` implementation.

use crate::helpers::{tesela_attrs, to_snake_case, unsupported_attr};
use proc_macro::TokenStream;
use quote::quote;
use syn::{DeriveInput, Ident, LitStr, Type, parse_macro_input};

#[derive(Default)]
struct Args {
    from: Option<Type>,
    to: Option<Type>,
    matching: Vec<(Ident, Ident)>,
    cardinality: Option<Ident>,
    inverse: Option<Type>,
    name: Option<LitStr>,
}

pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    expand_checked(input)
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}
fn expand_checked(input: DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let ident = &input.ident;
    let args = parse_args(&input)?;
    let from = args
        .from
        .ok_or_else(|| syn::Error::new(ident.span(), "Link requires from = Object"))?;
    let to = args
        .to
        .ok_or_else(|| syn::Error::new(ident.span(), "Link requires to = Object"))?;
    let api_name = args
        .name
        .map_or_else(|| to_snake_case(&ident.to_string()), |value| value.value());
    let cardinality = match args.cardinality {
        None => quote!(None),
        Some(declared) => {
            let variant = match declared.to_string().as_str() {
                "one_to_one" => quote!(OneToOne),
                "one_to_many" => quote!(OneToMany),
                "many_to_one" => quote!(ManyToOne),
                "many_to_many" => quote!(ManyToMany),
                other => {
                    return Err(syn::Error::new(
                        declared.span(),
                        format!(
                            "unknown cardinality '{other}'; expected one_to_one, one_to_many, many_to_one or many_to_many"
                        ),
                    ));
                }
            };
            quote!(Some(::tesela::__private::LinkCardinality::#variant))
        }
    };
    let matching = args.matching.iter().map(|(from, to)| {
        let (source, target) = (from.to_string(), to.to_string());
        quote!(::tesela::__private::LinkCondition::Equal {
            from: ::tesela::__private::ApiName::new_unchecked(#source),
            to: ::tesela::__private::ApiName::new_unchecked(#target),
        })
    });
    let inverse = args.inverse.map_or_else(
        || quote!(None),
        |inverse| quote!(Some(<#inverse as ::tesela::Link>::definition().api_name)),
    );
    Ok(quote! {
        impl ::tesela::Link for #ident {
            type Source = #from;
            type Target = #to;
            fn definition() -> ::tesela::__private::LinkType {
                ::tesela::__private::LinkType { api_name: ::tesela::__private::ApiName::new_unchecked(#api_name), display: None, from: <#from as ::tesela::Object>::api_name(), to: <#to as ::tesela::Object>::api_name(), matching: vec![#(#matching),*], cardinality: #cardinality, inverse: #inverse, deprecated_at: None }
            }
        }
    })
}
fn parse_args(input: &DeriveInput) -> syn::Result<Args> {
    let mut args = Args::default();
    for attr in tesela_attrs(&input.attrs) {
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("from") {
                args.from = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("to") {
                args.to = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("matching") {
                let pairs;
                syn::parenthesized!(pairs in meta.input);
                args.matching = pairs
                    .parse_terminated(
                        |pair: syn::parse::ParseStream<'_>| {
                            let from = pair.parse()?;
                            pair.parse::<syn::Token![=]>()?;
                            Ok((from, pair.parse()?))
                        },
                        syn::Token![,],
                    )?
                    .into_iter()
                    .collect();
                return Ok(());
            }
            if meta.path.is_ident("cardinality") {
                args.cardinality = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("inverse") {
                args.inverse = Some(meta.value()?.parse()?);
                return Ok(());
            }
            if meta.path.is_ident("name") {
                args.name = Some(meta.value()?.parse()?);
                return Ok(());
            }
            Err(unsupported_attr(&meta, "Link"))
        })?;
    }
    Ok(args)
}
