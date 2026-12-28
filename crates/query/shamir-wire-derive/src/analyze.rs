use syn::parse::Parser;
use syn::visit_mut::VisitMut;
use syn::{
    punctuated::Punctuated, Attribute, Data, DeriveInput, Fields, GenericArgument, Lit, Meta,
    PathArguments, Token, Type,
};

#[derive(Debug)]
pub struct Model {
    pub name: syn::Ident,
    pub variants: Vec<syn::Variant>,
    pub crate_path: syn::Path,
    pub deny_unknown_fields: bool,
    pub variant_ids: Vec<u64>,
    pub reserved_ids: Vec<u64>,
}

/// Analyze derive input without invoking procedural-macro APIs.
pub fn analyze(input: DeriveInput) -> syn::Result<Model> {
    let name = input.ident.clone();
    if !input.generics.params.is_empty() {
        return Err(reject(&name, "<enum>", "generics/lifetimes"));
    }
    let Data::Enum(mut data) = input.data else {
        return Err(reject(&name, "<enum>", "non-enum input"));
    };

    let WireCodecAttrs {
        crate_path,
        explicit_ids,
        reserved_ids,
    } = parse_wire_codec_attrs(&input.attrs, &name)?;
    let mut deny_unknown_fields = false;
    for meta in &serde_metas(&input.attrs)? {
        let key = meta
            .path()
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "deny_unknown_fields" => deny_unknown_fields = true,
            "remote" | "tag" | "content" | "untagged" | "rename_all" => {
                return Err(reject_named_only(&name, &key));
            }
            other => return Err(reject(&name, "<enum>", other)),
        }
    }

    // `Self` in a named field type means this enum at the derive site, but the generated
    // payload structs are separate types where `Self` means themselves. Unnamed payloads
    // are inferred, never copied.
    let mut normalize_self = NormalizeSelf { name: &name };
    for variant in &mut data.variants {
        if let Fields::Named(fields) = &mut variant.fields {
            for field in &mut fields.named {
                normalize_self.visit_type_mut(&mut field.ty);
            }
        }
    }

    let mut variant_ids = Vec::with_capacity(data.variants.len());
    for variant in &data.variants {
        let variant_name = variant.ident.to_string();
        let mut explicit_id = None;
        for attr in variant
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("wire_codec"))
        {
            let Meta::List(list) = &attr.meta else {
                continue;
            };
            let metas = Punctuated::<Meta, Token![,]>::parse_terminated
                .parse2(list.tokens.clone())
                .map_err(|_| reject(&name, &variant_name, "malformed id"))?;
            for meta in metas {
                if !meta.path().is_ident("id") {
                    return Err(syn::Error::new_spanned(
                        meta,
                        "unsupported wire_codec attribute",
                    ));
                }
                if !explicit_ids {
                    return Err(reject(&name, &variant_name, "id without explicit_ids"));
                }
                if explicit_id.is_some() {
                    return Err(reject(&name, &variant_name, "duplicate variant id"));
                }
                explicit_id = Some(parse_id_value(&meta, &name, &variant_name)?);
            }
        }
        if explicit_ids {
            let Some(id) = explicit_id else {
                return Err(reject(&name, &variant_name, "missing variant id"));
            };
            if reserved_ids.contains(&id) {
                return Err(reject(
                    &name,
                    &variant_name,
                    "variant id collides with reserved id",
                ));
            }
            if variant_ids.contains(&id) {
                return Err(reject(&name, &variant_name, "duplicate variant id"));
            }
            variant_ids.push(id);
        } else {
            let id = variant_ids.len() as u64;
            variant_ids.push(id);
        }
        for meta in serde_metas(&variant.attrs)? {
            let key = meta
                .path()
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default();
            if !matches!(key.as_str(), "rename" | "alias" | "rename_all") {
                return Err(reject(&name, &variant.ident.to_string(), &key));
            }
        }
        match &variant.fields {
            Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                // The payload moves as is, so a field attribute would have no effect.
                if let Some(meta) = serde_metas(&fields.unnamed[0].attrs)?.first() {
                    let key = meta
                        .path()
                        .get_ident()
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    return Err(reject(
                        &name,
                        &variant.ident.to_string(),
                        &format!("newtype payload attribute {key}"),
                    ));
                }
                if directly_recursive(&fields.unnamed[0].ty, &name) {
                    // The error is attached to the offending field type, not to the enum name.
                    return Err(syn::Error::new_spanned(
                        &fields.unnamed[0].ty,
                        format!(
                            "WireCodec rejects enum `{name}`, variant `{}`: newtype payload \
                             recursively references the enum",
                            variant.ident
                        ),
                    ));
                }
            }
            Fields::Unnamed(_) => {
                return Err(reject(
                    &name,
                    &variant.ident.to_string(),
                    "tuple variant shape",
                ));
            }
            Fields::Named(fields) => {
                for field in &fields.named {
                    for meta in serde_metas(&field.attrs)? {
                        let key = meta
                            .path()
                            .get_ident()
                            .map(ToString::to_string)
                            .unwrap_or_default();
                        if !matches!(
                            key.as_str(),
                            "rename"
                                | "alias"
                                | "default"
                                | "skip_serializing_if"
                                | "deserialize_with"
                                | "serialize_with"
                                | "with"
                                | "skip"
                        ) {
                            return Err(reject(&name, &variant.ident.to_string(), &key));
                        }
                    }
                }
            }
            Fields::Unit => {}
        }
    }

    Ok(Model {
        name,
        variants: data.variants.into_iter().collect(),
        crate_path,
        deny_unknown_fields,
        variant_ids,
        reserved_ids,
    })
}

fn serde_metas(attrs: &[Attribute]) -> syn::Result<Vec<Meta>> {
    let mut out = Vec::new();
    for attr in attrs.iter().filter(|attr| attr.path().is_ident("serde")) {
        if let Meta::List(list) = &attr.meta {
            out.extend(
                Punctuated::<Meta, Token![,]>::parse_terminated.parse2(list.tokens.clone())?,
            );
        }
    }
    Ok(out)
}

struct WireCodecAttrs {
    crate_path: syn::Path,
    explicit_ids: bool,
    reserved_ids: Vec<u64>,
}

fn parse_wire_codec_attrs(attrs: &[Attribute], name: &syn::Ident) -> syn::Result<WireCodecAttrs> {
    let mut crate_path = syn::parse_quote!(::shamir_query_types);
    let mut explicit_ids = false;
    let mut reserved_ids = Vec::new();
    for attr in attrs
        .iter()
        .filter(|attr| attr.path().is_ident("wire_codec"))
    {
        let Meta::List(list) = &attr.meta else {
            continue;
        };
        let metas = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(list.tokens.clone())?;
        for meta in metas {
            if meta.path().is_ident("crate") {
                crate_path = syn::parse_str(&string_meta_value(&meta)?)?;
            } else if meta.path().is_ident("explicit_ids") {
                if !matches!(&meta, Meta::Path(_)) {
                    return Err(reject(name, "<enum>", "malformed explicit_ids"));
                }
                explicit_ids = true;
            } else if meta.path().is_ident("reserved") {
                let Meta::List(list) = &meta else {
                    return Err(reject(name, "<enum>", "malformed reserved"));
                };
                let ids = Punctuated::<syn::LitInt, Token![,]>::parse_terminated
                    .parse2(list.tokens.clone())
                    .map_err(|_| reject(name, "<enum>", "malformed reserved"))?;
                if ids.is_empty() {
                    return Err(reject(name, "<enum>", "malformed reserved"));
                }
                for id in ids {
                    let id = id
                        .base10_parse::<u64>()
                        .map_err(|_| reject(name, "<enum>", "malformed reserved"))?;
                    if reserved_ids.contains(&id) {
                        return Err(reject(name, "<enum>", "duplicate reserved id"));
                    }
                    reserved_ids.push(id);
                }
            } else {
                return Err(syn::Error::new_spanned(
                    meta,
                    "unsupported wire_codec attribute",
                ));
            }
        }
    }
    if !explicit_ids && !reserved_ids.is_empty() {
        return Err(reject(name, "<enum>", "reserved without explicit_ids"));
    }
    Ok(WireCodecAttrs {
        crate_path,
        explicit_ids,
        reserved_ids,
    })
}

fn parse_id_value(meta: &Meta, name: &syn::Ident, variant: &str) -> syn::Result<u64> {
    let Meta::NameValue(value) = meta else {
        return Err(reject(name, variant, "malformed id"));
    };
    let syn::Expr::Lit(expr) = &value.value else {
        return Err(reject(name, variant, "malformed id"));
    };
    let Lit::Int(lit) = &expr.lit else {
        return Err(reject(name, variant, "malformed id"));
    };
    lit.base10_parse::<u64>()
        .map_err(|_| reject(name, variant, "malformed id"))
}

fn string_meta_value(meta: &Meta) -> syn::Result<String> {
    match meta {
        Meta::NameValue(value) => match &value.value {
            syn::Expr::Lit(expr) => match &expr.lit {
                Lit::Str(value) => Ok(value.value()),
                _ => Err(syn::Error::new_spanned(meta, "expected string literal")),
            },
            _ => Err(syn::Error::new_spanned(meta, "expected string literal")),
        },
        _ => Err(syn::Error::new_spanned(
            meta,
            "expected name-value attribute",
        )),
    }
}

fn reject_named_only(name: &syn::Ident, attribute: &str) -> syn::Error {
    syn::Error::new(
        name.span(),
        format!(
            "WireCodec rejects enum `{name}`: serde `{attribute}` only shaped the removed named \
             form and has no effect; delete it"
        ),
    )
}

/// Replaces a bare `Self` path with the enum name; untouched tokens keep their spans.
struct NormalizeSelf<'a> {
    name: &'a syn::Ident,
}

impl VisitMut for NormalizeSelf<'_> {
    fn visit_type_mut(&mut self, ty: &mut Type) {
        if let Type::Path(path) = ty {
            if path.qself.is_none()
                && path.path.segments.len() == 1
                && path.path.segments[0].ident == "Self"
                && path.path.segments[0].arguments.is_empty()
            {
                path.path.segments[0].ident = self.name.clone();
                return;
            }
        }
        syn::visit_mut::visit_type_mut(self, ty);
    }
}

/// Recursion is judged syntactically: a bare path naming the enum (`Enum`, `Self` or
/// `self::Enum`) is rejected, same-named types from other modules are accepted, and
/// `Box`/`Option` wrappers are descended into.
fn directly_recursive(ty: &Type, name: &syn::Ident) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    if path.qself.is_some() {
        return false;
    }
    let segments = &path.path.segments;
    let Some(last) = segments.last() else {
        return false;
    };
    let bare_match = match segments.len() {
        1 => last.ident == *name || last.ident == "Self",
        2 => last.ident == *name && segments[0].ident == "self",
        _ => false,
    };
    if bare_match {
        return true;
    }
    if !matches!(last.ident.to_string().as_str(), "Box" | "Option") {
        return false;
    }
    let PathArguments::AngleBracketed(arguments) = &last.arguments else {
        return false;
    };
    arguments.args.iter().any(
        |argument| matches!(argument, GenericArgument::Type(ty) if directly_recursive(ty, name)),
    )
}

fn reject(name: &syn::Ident, variant: &str, attribute: &str) -> syn::Error {
    syn::Error::new(
        name.span(),
        format!(
            "WireCodec rejects enum `{name}`, variant `{variant}`, attribute/shape `{attribute}`"
        ),
    )
}
