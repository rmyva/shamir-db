use syn::parse::Parser;
use syn::{
    punctuated::Punctuated, Attribute, Data, DeriveInput, Fields, GenericArgument, Lit, Meta,
    PathArguments, Token, Type,
};

#[derive(Debug)]
pub struct Model {
    pub name: syn::Ident,
    pub variants: Vec<syn::Variant>,
    pub remote_attrs: Vec<Meta>,
    pub named_with: Option<syn::Path>,
    pub crate_path: syn::Path,
    pub deny_unknown_fields: bool,
}

/// Analyze derive input without invoking procedural-macro APIs.
pub fn analyze(input: DeriveInput) -> syn::Result<Model> {
    let name = input.ident.clone();
    if !input.generics.params.is_empty() {
        return Err(reject(&name, "<enum>", "generics/lifetimes"));
    }
    let Data::Enum(data) = input.data else {
        return Err(reject(&name, "<enum>", "non-enum input"));
    };

    let (crate_path, named_with) = parse_wire_codec_attrs(&input.attrs, &name)?;
    let mut remote_attrs = Vec::new();
    let mut has_remote = false;
    let mut has_tag = false;
    let mut has_content = false;
    let mut is_untagged = false;
    let mut deny_unknown_fields = false;
    let container_metas = serde_metas(&input.attrs)?;
    for meta in &container_metas {
        let key = meta
            .path()
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match key.as_str() {
            "remote" => {
                has_remote = true;
                if named_with.is_none() && meta_value(meta)? != "Self" {
                    return Err(reject(&name, "<enum>", "remote"));
                }
            }
            "tag" => has_tag = true,
            "content" => has_content = true,
            "rename_all" => {}
            "untagged" => is_untagged = true,
            "deny_unknown_fields" => deny_unknown_fields = true,
            "transparent" => return Err(reject(&name, "<enum>", "transparent")),
            "from" | "try_from" | "into" | "bound" => {
                return Err(reject(&name, "<enum>", &key));
            }
            "flatten" => return Err(reject(&name, "<enum>", "flatten")),
            bad => return Err(reject(&name, "<enum>", bad)),
        }
        if key != "remote" {
            // Preserve Serde's complete container contract on the hidden remote derive.
            remote_attrs.push(meta.clone());
        }
    }
    if let Some(attribute) = named_with_conflict(
        named_with.is_some(),
        has_remote,
        has_tag,
        has_content,
        is_untagged,
    ) {
        return Err(reject_named_with_conflict(&name, attribute));
    }
    // An untagged enum gets the same numeric form: every variant carries its declaration index,
    // so the wire decode never retries shapes. Its named path stays serde's own untagged derive.
    if is_untagged && has_tag {
        return Err(reject(&name, "<enum>", "untagged together with tag"));
    }
    if !has_tag && !is_untagged && named_with.is_none() {
        return Err(reject(&name, "<enum>", "tag"));
    }
    if !has_remote && named_with.is_none() {
        return Err(reject(&name, "<enum>", "remote = \"Self\""));
    }

    for variant in &data.variants {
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
                // The numeric path moves the payload as is, so a field attribute would apply in
                // the named path only.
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
                    return Err(reject(
                        &name,
                        &variant.ident.to_string(),
                        "newtype payload recursively references enum",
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
        remote_attrs,
        named_with,
        crate_path,
        deny_unknown_fields,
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

fn meta_value(meta: &Meta) -> syn::Result<String> {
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

fn parse_wire_codec_attrs(
    attrs: &[Attribute],
    name: &syn::Ident,
) -> syn::Result<(syn::Path, Option<syn::Path>)> {
    let mut crate_path = syn::parse_quote!(::shamir_query_types);
    let mut named_with = None;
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
                let value = string_meta_value(&meta, name, "crate")?;
                crate_path = syn::parse_str(&value)?;
            } else if meta.path().is_ident("named_with") {
                if named_with.is_some() {
                    return Err(named_with_error(
                        name,
                        "`named_with` may be specified only once",
                    ));
                }
                let value = string_meta_value(&meta, name, "named_with")?;
                named_with = Some(syn::parse_str::<syn::Path>(&value).map_err(|_| {
                    named_with_error(
                        name,
                        "`named_with` must be a string literal containing a module path",
                    )
                })?);
            } else {
                return Err(syn::Error::new_spanned(
                    meta,
                    "unsupported wire_codec attribute",
                ));
            }
        }
    }
    Ok((crate_path, named_with))
}

fn string_meta_value(meta: &Meta, name: &syn::Ident, key: &str) -> syn::Result<String> {
    match meta {
        Meta::NameValue(value) => match &value.value {
            syn::Expr::Lit(expr) => match &expr.lit {
                Lit::Str(value) => Ok(value.value()),
                _ if key == "named_with" => Err(named_with_error(
                    name,
                    "`named_with` must be a string literal containing a module path",
                )),
                _ => Err(syn::Error::new_spanned(meta, "expected string literal")),
            },
            _ if key == "named_with" => Err(named_with_error(
                name,
                "`named_with` must be a string literal containing a module path",
            )),
            _ => Err(syn::Error::new_spanned(meta, "expected string literal")),
        },
        _ if key == "named_with" => Err(named_with_error(
            name,
            "`named_with` must be a string literal containing a module path",
        )),
        _ => Err(syn::Error::new_spanned(
            meta,
            "expected name-value attribute",
        )),
    }
}

fn named_with_error(name: &syn::Ident, detail: &str) -> syn::Error {
    syn::Error::new(
        name.span(),
        format!("WireCodec rejects enum `{name}`: {detail}"),
    )
}

fn named_with_conflict(
    named_with: bool,
    remote: bool,
    tag: bool,
    content: bool,
    untagged: bool,
) -> Option<&'static str> {
    if !named_with {
        return None;
    }
    if remote {
        Some("remote")
    } else if tag {
        Some("tag")
    } else if content {
        Some("content")
    } else if untagged {
        Some("untagged")
    } else {
        None
    }
}

fn reject_named_with_conflict(name: &syn::Ident, conflicting: &str) -> syn::Error {
    syn::Error::new(
        name.span(),
        format!(
            "WireCodec rejects enum `{name}`: `named_with` cannot be combined with `{conflicting}`"
        ),
    )
}

fn directly_recursive(ty: &Type, name: &syn::Ident) -> bool {
    let Type::Path(path) = ty else {
        return false;
    };
    let Some(segment) = path.path.segments.last() else {
        return false;
    };
    if segment.ident == *name || (path.path.segments.len() == 1 && segment.ident == "Self") {
        return true;
    }
    if !matches!(segment.ident.to_string().as_str(), "Box" | "Option") {
        return false;
    }
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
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
