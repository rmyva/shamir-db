//! `WireCodec` generates mode-aware Serde implementations for internally tagged, adjacently tagged
//! and untagged enums, preserving their named path through serde's `remote = "Self"` derive. Direct self-recursive newtype payloads
//! (including `Box<Self>` and `Option<Self>`) are rejected. An indirect cycle through another type
//! can still make serde's `TaggedSerializer` recurse without bound; CI compile-and-bytes coverage
//! and later migration CI are responsible for catching that class.
//!
//! Enums with `#[wire_codec(named_with = "module_path")]` use that module's handwritten
//! Serde functions when wire mode is off; their numeric path remains derived by `WireCodec`.

use proc_macro::TokenStream;
use syn::{parse_macro_input, DeriveInput};

mod analyze;

/// Derive mode-aware Serde traits for an internally tagged, adjacently tagged or untagged enum. Use
/// `#[wire_codec(named_with = "module_path")]` for a type whose named serde implementation is
/// handwritten; otherwise the named path is generated from `remote = "Self"`.
#[proc_macro_derive(WireCodec, attributes(serde, wire_codec))]
pub fn derive_wire_codec(input: TokenStream) -> TokenStream {
    match analyze::analyze(parse_macro_input!(input as DeriveInput)) {
        Ok(model) => expand(model).into(),
        Err(error) => error.into_compile_error().into(),
    }
}

fn expand(model: analyze::Model) -> proc_macro2::TokenStream {
    use quote::{format_ident, quote};
    use syn::{parse::Parser, punctuated::Punctuated, Fields, Meta, Token};

    let name = &model.name;
    let crate_path = &model.crate_path;
    let remote = format_ident!("__WireCodecRemote{}", name);
    let remote_name = syn::LitStr::new(&name.to_string(), name.span());
    let remote_attrs = &model.remote_attrs;
    // The hidden remote enum keeps only serde and doc attributes of a variant: another attribute,
    // such as the `#[default]` of a `derive(Default)`, is valid on the original item only.
    let variants: Vec<syn::Variant> = model
        .variants
        .iter()
        .cloned()
        .map(|mut variant| {
            variant
                .attrs
                .retain(|attr| attr.path().is_ident("serde") || attr.path().is_ident("doc"));
            variant
        })
        .collect();
    let named_with = &model.named_with;
    let named_serialize = named_with.as_ref().map_or_else(
        || quote!(#remote::serialize(self, serializer)),
        |path| quote!(#path::serialize(self, serializer)),
    );
    let named_deserialize = named_with.as_ref().map_or_else(
        || quote!(#remote::deserialize(deserializer)),
        |path| quote!(#path::deserialize(deserializer)),
    );
    let remote_definition = named_with.is_none().then(|| {
        quote! {
            #[derive(::serde::Serialize, ::serde::Deserialize)]
            #[serde(remote = #remote_name, #(#remote_attrs),*)]
            enum #remote { #(#variants,)* }
        }
    });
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
    let encode_arms = model.variants.iter().enumerate().map(|(id, variant)| {
        let variant_name = &variant.ident;
        let id = id as u64;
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
                quote! {
                    Self::#variant_name { #(#names),* } => {
                        let payload = #payload { #(#names),* };
                        let mut map = serializer.serialize_map(Some(1))?;
                        map.serialize_entry(&#id, &payload)?;
                        map.end()
                    }
                }
            }
            Fields::Unnamed(_) => unreachable!("tuple variants rejected by analysis"),
        }
    });
    let decode_arms = model.variants.iter().enumerate().map(|(id, variant)| {
        let variant_name = &variant.ident;
        let id = id as u64;
        match &variant.fields {
            Fields::Unit => quote!(#id => map.next_value::<()>().map(|()| #name::#variant_name)),
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                let payload_type = &fields.unnamed[0].ty;
                quote!(#id => map.next_value::<#payload_type>().map(#name::#variant_name))
            }
            Fields::Named(fields) => {
                let payload = format_ident!("__WireCodec{}{}Payload", name, variant_name);
                let names: Vec<_> = fields.named.iter().map(|field| field.ident.as_ref().expect("named field")).collect();
                quote!(#id => map.next_value::<#payload>().map(|payload| #name::#variant_name { #(#names: payload.#names),* }))
            }
            Fields::Unnamed(_) => unreachable!("tuple variants rejected by analysis"),
        }
    });
    let unit_arms = model
        .variants
        .iter()
        .enumerate()
        .filter_map(|(id, variant)| {
            if matches!(variant.fields, Fields::Unit) {
                let variant_name = &variant.ident;
                let id = id as u64;
                Some(quote!(#id => Ok(#name::#variant_name),))
            } else {
                None
            }
        });
    let payload_ids = model
        .variants
        .iter()
        .enumerate()
        .filter_map(|(id, variant)| {
            if matches!(variant.fields, Fields::Unit) {
                None
            } else {
                let id = id as u64;
                Some(quote!(#id))
            }
        });

    quote! {
        #remote_definition
        #(#payloads)*
        impl ::serde::Serialize for #name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                if !#crate_path::wire::codec::is_wire_mode() { return #named_serialize; }
                use ::serde::ser::SerializeMap as _;
                match self { #(#encode_arms)* }
            }
        }
        impl<'de> ::serde::Deserialize<'de> for #name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                if !#crate_path::wire::codec::is_wire_mode() { return #named_deserialize; }
                struct Id(u64);
                impl<'de> ::serde::Deserialize<'de> for Id {
                    fn deserialize<D: ::serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                        struct V;
                        impl<'de> ::serde::de::Visitor<'de> for V {
                            type Value = Id;
                            fn expecting(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result { f.write_str("unsigned enum identifier") }
                            fn visit_u8<E: ::serde::de::Error>(self, id:u8)->Result<Id,E>{Ok(Id(u64::from(id)))}
                            fn visit_u16<E: ::serde::de::Error>(self, id:u16)->Result<Id,E>{Ok(Id(u64::from(id)))}
                            fn visit_u32<E: ::serde::de::Error>(self, id:u32)->Result<Id,E>{Ok(Id(u64::from(id)))}
                            fn visit_u64<E: ::serde::de::Error>(self, id:u64)->Result<Id,E>{Ok(Id(id))}
                        }
                        ::serde::Deserializer::deserialize_identifier(d,V)
                    }
                }
                struct V;
                impl<'de> ::serde::de::Visitor<'de> for V {
                    type Value = #name;
                    fn expecting(&self,f:&mut ::core::fmt::Formatter<'_>)->::core::fmt::Result{f.write_str("unsigned enum id or one-entry map")}
                    fn visit_u8<E: ::serde::de::Error>(self,id:u8)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u16<E: ::serde::de::Error>(self,id:u16)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u32<E: ::serde::de::Error>(self,id:u32)->Result<Self::Value,E>{self.visit_u64(u64::from(id))}
                    fn visit_u64<E: ::serde::de::Error>(self,id:u64)->Result<Self::Value,E>{match id{
                        #(#unit_arms)*
                        #(#payload_ids => Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE)),)*
                        _=>Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))
                    }}
                    fn visit_i8<E: ::serde::de::Error>(self,_:i8)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i16<E: ::serde::de::Error>(self,_:i16)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i32<E: ::serde::de::Error>(self,_:i32)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i64<E: ::serde::de::Error>(self,_:i64)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_i128<E: ::serde::de::Error>(self,_:i128)->Result<Self::Value,E>{Err(E::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}
                    fn visit_map<A: ::serde::de::MapAccess<'de>>(self,mut map:A)->Result<Self::Value,A::Error>{
                        let id=map.next_key::<Id>()?.ok_or_else(||::serde::de::Error::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE))?.0;
                        let value=match id{#(#decode_arms,)* _=>Err(::serde::de::Error::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER))}?;
                        if map.next_key::<::serde::de::IgnoredAny>()?.is_some(){return Err(::serde::de::Error::custom(#crate_path::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES));} Ok(value)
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
                ::serde::Deserializer::deserialize_any(deserializer,V)
            }
        }
    }
}

#[cfg(test)]
mod tests;
