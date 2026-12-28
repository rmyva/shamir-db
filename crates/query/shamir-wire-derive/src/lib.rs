//! `WireCodec` generates numeric Serde implementations for enums: a unit variant is its id, any
//! other variant a one-entry `{id: payload}` map, whatever serializer carries it. The only serde
//! container attribute left is `deny_unknown_fields`, which applies to struct-variant payloads.
//! Direct self-recursive newtype payloads (including `Box<Self>` and `Option<Self>`) are rejected.
//!
//! `#[wire_codec(explicit_ids)]` opts into `#[wire_codec(id = N)]` variant ids, with
//! `#[wire_codec(reserved(...))]` ids refused by decode.

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{parse::Parser, punctuated::Punctuated, DeriveInput, Fields, Meta, Token};

mod analyze;

/// Derive numeric Serde traits for an enum.
#[proc_macro_derive(WireCodec, attributes(serde, wire_codec))]
pub fn derive_wire_codec(input: TokenStream) -> TokenStream {
    match analyze::analyze(syn::parse_macro_input!(input as DeriveInput)) {
        Ok(model) => expand(model).into(),
        Err(error) => error.into_compile_error().into(),
    }
}

fn expand(model: analyze::Model) -> proc_macro2::TokenStream {
    let name = &model.name;
    let crate_path = &model.crate_path;
    // Reserved ids have no arms and fall through to the `_` invalid-identifier error.
    let _ = &model.reserved_ids;
    let name_lit = syn::LitStr::new(&name.to_string(), name.span());
    let payloads = model.variants.iter().filter_map(|variant| {
        let variant_name = &variant.ident;
        let Fields::Named(fields) = &variant.fields else {
            return None;
        };
        let owned = format_ident!("__WireCodec{}{}Payload", name, variant_name);
        let borrowed = format_ident!("__WireCodec{}{}Ref", name, variant_name);
        let owned_fields = fields.named.iter().map(|field| {
            let field_name = &field.ident;
            let ty = &field.ty;
            let attrs = &field.attrs;
            quote!(#(#attrs)* #field_name: #ty)
        });
        let borrowed_fields = fields.named.iter().map(|field| {
            let field_name = &field.ident;
            let ty = &field.ty;
            let borrowed_attrs = field.attrs.iter().filter_map(|attr| {
                if !attr.path().is_ident("serde") {
                    return Some(quote!(#attr));
                }
                let syn::Meta::List(list) = &attr.meta else {
                    return None;
                };
                let parsed = Punctuated::<Meta, Token![,]>::parse_terminated
                    .parse2(list.tokens.clone())
                    .expect("Serde attributes were parsed by analyze");
                let retained: Vec<_> = parsed
                    .into_iter()
                    .filter(|meta| {
                        !meta.path().get_ident().is_some_and(|ident| {
                            matches!(
                                ident.to_string().as_str(),
                                "default" | "deserialize_with" | "alias"
                            )
                        })
                    })
                    .collect();
                (!retained.is_empty()).then(|| quote!(#[serde(#(#retained),*)]))
            });
            quote!(#(#borrowed_attrs)* #field_name: &'__wire_codec #ty)
        });
        let deny_attr = model
            .deny_unknown_fields
            .then(|| quote!(#[serde(deny_unknown_fields)]));
        Some(quote! {
            #[derive(::serde::Serialize)]
            #deny_attr
            struct #borrowed<'__wire_codec> { #(#borrowed_fields,)* }
            #[derive(::serde::Deserialize)]
            #deny_attr
            struct #owned { #(#owned_fields,)* }
        })
    });
    let encode_arms = model
        .variants
        .iter()
        .zip(&model.variant_ids)
        .map(|(variant, id)| {
            let variant_name = &variant.ident;
            let id = *id;
            match &variant.fields {
                Fields::Unit => quote!(Self::#variant_name => serializer.serialize_u64(#id),),
                Fields::Unnamed(fields) if fields.unnamed.len() == 1 => quote! {
                    Self::#variant_name(value) => {
                        let mut map = serializer.serialize_map(Some(1))?;
                        map.serialize_entry(&#id, value)?;
                        map.end()
                    }
                },
                Fields::Named(fields) => {
                    let payload = format_ident!("__WireCodec{}{}Ref", name, variant_name);
                    let names: Vec<_> = fields
                        .named
                        .iter()
                        .map(|field| field.ident.as_ref().expect("named field"))
                        .collect();
                    // Independent bindings: a field named `serializer` must not shadow the
                    // method's serializer parameter.
                    let bindings: Vec<_> = fields
                        .named
                        .iter()
                        .map(|field| {
                            format_ident!(
                                "__wire_codec_binding_{}",
                                field.ident.as_ref().expect("named field")
                            )
                        })
                        .collect();
                    quote! {
                        Self::#variant_name { #(#names: #bindings),* } => {
                            let payload = #payload { #(#names: #bindings),* };
                            let mut map = serializer.serialize_map(Some(1))?;
                            map.serialize_entry(&#id, &payload)?;
                            map.end()
                        }
                    }
                }
                Fields::Unnamed(_) => unreachable!("tuple variants rejected by analysis"),
            }
        });
    let decode_arms = model
        .variants
        .iter()
        .zip(&model.variant_ids)
        .map(|(variant, id)| {
            let variant_name = &variant.ident;
            let variant_lit = syn::LitStr::new(&variant_name.to_string(), variant_name.span());
            let id = *id;
            let wrap = quote! {
                .map_err(|error| #crate_path::wire::codec::entry::context_member(
                    #name_lit,
                    #id,
                    ::core::option::Option::Some(#variant_lit),
                    error,
                ))
            };
            match &variant.fields {
                Fields::Unit => quote!(#id => map.next_value::<()>().map(|()| #name::#variant_name)#wrap),
                Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                    // The payload type is inferred from the constructor, so user-local
                    // names never reach the visitor method.
                    quote!(#id => map.next_value().map(#name::#variant_name)#wrap)
                }
                Fields::Named(fields) => {
                    let payload = format_ident!("__WireCodec{}{}Payload", name, variant_name);
                    let names: Vec<_> = fields.named.iter().map(|field| field.ident.as_ref().expect("named field")).collect();
                    quote!(#id => map.next_value::<#payload>().map(|__wire_codec_payload| #name::#variant_name { #(#names: __wire_codec_payload.#names),* })#wrap)
                }
                Fields::Unnamed(_) => unreachable!("tuple variants rejected by analysis"),
            }
        });
    let unit_arms = model
        .variants
        .iter()
        .zip(&model.variant_ids)
        .filter_map(|(variant, id)| {
            if matches!(variant.fields, Fields::Unit) {
                let variant_name = &variant.ident;
                let id = *id;
                Some(quote!(#id => Ok(#name::#variant_name),))
            } else {
                None
            }
        });
    let payload_id_arms: Vec<_> = model
        .variants
        .iter()
        .zip(&model.variant_ids)
        .filter_map(|(variant, id)| {
            if matches!(variant.fields, Fields::Unit) {
                None
            } else {
                let variant_name = &variant.ident;
                let variant_lit = syn::LitStr::new(&variant_name.to_string(), variant_name.span());
                let id = *id;
                Some(quote! {
                    #id => Err(#crate_path::wire::codec::entry::context_member_error(
                        #name_lit,
                        #id,
                        ::core::option::Option::Some(#variant_lit),
                        #crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
                    )),
                })
            }
        })
        .collect();

    quote! {
        #(#payloads)*
        impl ::serde::Serialize for #name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use ::serde::ser::SerializeMap as _;
                match self { #(#encode_arms)* }
            }
        }
        impl<'de> ::serde::Deserialize<'de> for #name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct __WireCodecId(u64);
                impl<'de> ::serde::Deserialize<'de> for __WireCodecId {
                    fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct __WireCodecIdVisitor;
                        impl<'de> ::serde::de::Visitor<'de> for __WireCodecIdVisitor {
                            type Value = __WireCodecId;
                            fn expecting(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result { f.write_str("unsigned enum identifier") }
                            fn visit_u8<E: ::serde::de::Error>(self, id:u8)->Result<__WireCodecId,E>{Ok(__WireCodecId(u64::from(id)))}
                            fn visit_u16<E: ::serde::de::Error>(self, id:u16)->Result<__WireCodecId,E>{Ok(__WireCodecId(u64::from(id)))}
                            fn visit_u32<E: ::serde::de::Error>(self, id:u32)->Result<__WireCodecId,E>{Ok(__WireCodecId(u64::from(id)))}
                            fn visit_u64<E: ::serde::de::Error>(self, id:u64)->Result<__WireCodecId,E>{Ok(__WireCodecId(id))}
                        }
                        ::serde::Deserializer::deserialize_identifier(d,__WireCodecIdVisitor)
                    }
                }
                struct __WireCodecVisitor;
                impl<'de> ::serde::de::Visitor<'de> for __WireCodecVisitor {
                    type Value = #name;
                    fn expecting(&self,f:&mut ::core::fmt::Formatter<'_>)->::core::fmt::Result{f.write_str("unsigned enum id or one-entry map")}
                    fn visit_u8<E: ::serde::de::Error>(self,id:u8)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u16<E: ::serde::de::Error>(self,id:u16)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u32<E: ::serde::de::Error>(self,id:u32)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u64<E: ::serde::de::Error>(self,id:u64)->Result<Self::Value,E>{match id{
                        #(#unit_arms)*
                        #(#payload_id_arms)*
                        _=>Err(#crate_path::wire::codec::entry::context_member_error(
                            #name_lit,
                            id,
                            ::core::option::Option::None,
                            #crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                        ))
                    }}
                    fn visit_i8<E: ::serde::de::Error>(self,_:i8)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i16<E: ::serde::de::Error>(self,_:i16)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i32<E: ::serde::de::Error>(self,_:i32)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i64<E: ::serde::de::Error>(self,_:i64)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i128<E: ::serde::de::Error>(self,_:i128)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_map<A: ::serde::de::MapAccess<'de>>(self,mut map:A)->Result<Self::Value,A::Error>{
                        let id=map.next_key::<__WireCodecId>()?.ok_or_else(||::serde::de::Error::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))?.0;
                        let value=match id{#(#decode_arms,)* _=>Err(#crate_path::wire::codec::entry::context_member_error(
                            #name_lit,
                            id,
                            ::core::option::Option::None,
                            #crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                        ))}?;
                        if map.next_key::<::serde::de::IgnoredAny>()?.is_some(){return Err(#crate_path::wire::codec::entry::context_member_error(
                            #name_lit,
                            id,
                            ::core::option::Option::None,
                            #crate_path::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                        ));} Ok(value)
                    }
                    fn visit_seq<A: ::serde::de::SeqAccess<'de>>(self,_:A)->Result<Self::Value,A::Error>{Err(::serde::de::Error::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_bool<E: ::serde::de::Error>(self,_:bool)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_f32<E: ::serde::de::Error>(self,_:f32)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_f64<E: ::serde::de::Error>(self,_:f64)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_char<E: ::serde::de::Error>(self,_:char)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_str<E: ::serde::de::Error>(self,_:&str)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_borrowed_str<E: ::serde::de::Error>(self,_:&'de str)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_string<E: ::serde::de::Error>(self,_: ::std::string::String)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_bytes<E: ::serde::de::Error>(self,_:&[u8])->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_borrowed_bytes<E: ::serde::de::Error>(self,_:&'de [u8])->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_byte_buf<E: ::serde::de::Error>(self,_: ::std::vec::Vec<u8>)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_unit<E: ::serde::de::Error>(self)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                    fn visit_none<E: ::serde::de::Error>(self)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))}
                }
                ::serde::Deserializer::deserialize_any(deserializer,__WireCodecVisitor)
            }
        }
    }
}

#[cfg(test)]
mod tests;
