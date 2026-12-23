//! Lowering half of the `q!` macro — see [`crate::query_parse`] for parsing.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::Ident;

use crate::filter_lower::{ident_literal, segments_to_field_path};
use crate::query_parse::{
    CallMacro, CallName, DeleteMacro, DocMapAst, FieldPathAst, InsertMacro, OrderDir, QMacro,
    QueryMacro, SelectItemAst, TableArg, TableName, UpdateMacro, UpsertMacro,
};
use crate::{filter_lower, MacroInput};

// ── code generation ────────────────────────────────────────────────

impl QueryMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        // -- from --
        let mut chain = match &self.table {
            TableArg::Simple(name) => {
                let table_expr = match name {
                    TableName::Ident(id) => {
                        let s = unraw(id);
                        quote! { #s }
                    }
                    TableName::Lit(lit) => quote! { #lit },
                };
                quote! {
                    #root::query::Query::from(#table_expr)
                }
            }
            TableArg::Repo { repo, table } => {
                let r = unraw(repo);
                let t = unraw(table);
                quote! {
                    #root::query::Query::with_repo(#r, #t)
                }
            }
        };

        // FK1: the scope must be attached BEFORE any resolving method
        // (group_by / order_by resolve through the scope during the chain);
        // `__q_scope` is bound at the head of the generated closure.
        chain = quote! { #chain.with_scope(::std::rc::Rc::clone(&__q_scope)) };

        // -- where -- (FK1: leaf filters resolve through `scope`; the whole
        // expansion runs in a fallible closure so an unresolved spelling is
        // a typed refusal, never a minted ID)
        let mut where_ts = None;
        if let Some(expr) = &self.where_clause {
            let filter_ts = filter_lower::lower_expr_scoped(expr, root, scope)?;
            where_ts = Some(filter_ts);
        }

        // -- group_by --
        if !self.group_by_fields.is_empty() {
            let fields: Vec<TokenStream2> = self
                .group_by_fields
                .iter()
                .map(|field| match field {
                    FieldPathAst::Idents(names) => {
                        let names: Vec<_> = names.iter().map(ident_literal).collect();
                        quote! { vec![#(#names.to_owned()),*] }
                    }
                    FieldPathAst::Lit(lit) => quote! {
                        vec![#lit.to_owned()]
                    },
                })
                .collect();
            chain = quote! { #chain.group_by_many([#( #fields ),*]) };
        }

        let mut having_ts = None;
        if let Some(expr) = &self.having_clause {
            let filter_ts = filter_lower::lower_expr_scoped(expr, root, scope)?;
            having_ts = Some(filter_ts);
        }

        // -- select --
        if !self.select_items.is_empty() {
            // One `as` turns the whole list into named/unnamed items: the
            // array holds one type.
            let aliased = self
                .select_items
                .iter()
                .any(|item| alias_of(item).is_some());
            let items: Vec<TokenStream2> = self
                .select_items
                .iter()
                .map(|item| {
                    let lowered = lower_select_item(item, root)?;
                    Ok(match alias_of(item) {
                        Some(alias) => {
                            let label = ident_literal(alias);
                            quote! { #root::select::named(#label, #lowered) }
                        }
                        None if aliased => quote! { #root::select::unnamed(#lowered) },
                        None => lowered,
                    })
                })
                .collect::<syn::Result<Vec<_>>>()?;
            chain = quote! { #chain.select([#( #items ),*]) };
        }

        // -- distinct --
        if self.select_distinct {
            chain = quote! { #chain.distinct() };
        }

        // -- order_by --
        let mut order_by = Vec::with_capacity(self.order_by_items.len());
        for (field, dir) in &self.order_by_items {
            let path = field_path_tokens(field);
            order_by.push(match dir {
                OrderDir::Asc => quote! { .order_by_asc(#path) },
                OrderDir::Desc => quote! { .order_by_desc(#path) },
            });
        }
        chain = quote! { #chain #(#order_by)* };

        // -- limit --
        if let Some(lit) = &self.limit {
            chain = quote! { #chain.limit(#lit) };
        }

        // -- offset --
        if let Some(lit) = &self.offset {
            chain = quote! { #chain.offset(#lit) };
        }

        // Terminal .build() inside a fallible closure (FK1: filter leaf
        // lowering is fallible; the closure converts via From<DictError>).
        let where_apply = where_ts
            .map(|f| quote! { let __q = __q.where_(#f); })
            .unwrap_or_default();
        let having_apply = having_ts
            .map(|f| quote! { let __q = __q.having(#f); })
            .unwrap_or_default();
        Ok(quote! {{
            (|| -> ::core::result::Result<
                #root::shamir_query_types::read::ReadQuery,
                #root::query::QueryBuildError,
            > {
                let __q_scope = ::std::rc::Rc::clone(&(#scope));
                let __q = #chain;
                #where_apply
                #having_apply
                __q.build()
            })()
        }})
    }
}

// ── write code generation ──────────────────────────────────────────

/// Emit tokens for a `DocMapAst` through the builder's `write::doc()`.
///
/// `Doc::set` is fallible (RV-QUERY-BUILDER-20D9732A), so each `.set` is
/// followed by an unwrap that panics with the typed error — the macro layer
/// keeps its infallible ergonomics while the setter itself never panics.
///
/// **Note:** over-deep literal values (nesting beyond `MAX_FILTER_DEPTH`)
/// therefore PANIC at macro construction.
fn lower_doc_map(doc: &DocMapAst, root: &TokenStream2) -> TokenStream2 {
    let entries: Vec<TokenStream2> = doc
        .pairs
        .iter()
        .map(|(key, val)| {
            quote! {
                .set(#key, #val).unwrap_or_else(|e| {
                    ::core::panic!("q! doc construction failed: {e}")
                })
            }
        })
        .collect();
    quote! { #root::write::doc() #(#entries)* }
}

/// Emit a table constructor prefix for write builders.
fn write_table_tokens(
    table: &TableArg,
    builder_path: TokenStream2,
    simple_fn: TokenStream2,
) -> TokenStream2 {
    match table {
        TableArg::Simple(name) => {
            let table_expr = match name {
                TableName::Ident(id) => {
                    let s = unraw(id);
                    quote! { #s }
                }
                TableName::Lit(lit) => quote! { #lit },
            };
            quote! { #builder_path::#simple_fn(#table_expr) }
        }
        TableArg::Repo { repo, table } => {
            let r = unraw(repo);
            let t = unraw(table);
            quote! { #builder_path::with_repo(#r, #t) }
        }
    }
}

impl InsertMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let chain = write_table_tokens(
            &self.table,
            quote! { #root::write::Insert },
            quote! { into },
        );
        let rows: Vec<TokenStream2> = self
            .docs
            .iter()
            .map(|doc| {
                let doc_ts = lower_doc_map(doc, root);
                quote! { .row(#doc_ts) }
            })
            .collect();
        Ok(quote! {{
            (|| -> ::core::result::Result<
                #root::shamir_query_types::write::InsertOp,
                #root::write::BuilderError,
            > {
                ::core::result::Result::Ok(#chain #(#rows)* .build(&*(#scope))?)
            })()
        }})
    }
}

impl UpdateMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let mut chain = write_table_tokens(
            &self.table,
            quote! { #root::write::Update },
            quote! { table },
        );
        let doc_ts = lower_doc_map(&self.set_doc, root);
        chain = quote! { #chain.set(#doc_ts) };
        if let Some(expr) = &self.where_clause {
            let filter_ts = filter_lower::lower_expr_scoped(expr, root, scope)?;
            chain = quote! { #chain.where_(#filter_ts) };
        }
        Ok(quote! {{
            (|| -> ::core::result::Result<
                #root::shamir_query_types::write::UpdateOp,
                #root::write::BuilderError,
            > {
                ::core::result::Result::Ok(#chain.scoped(::std::rc::Rc::clone(&(#scope))).build()?)
            })()
        }})
    }
}

impl DeleteMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let mut chain = write_table_tokens(
            &self.table,
            quote! { #root::write::Delete },
            quote! { from_table },
        );
        let filter_ts = filter_lower::lower_expr_scoped(&self.where_clause, root, scope)?;
        chain = quote! { #chain.where_(#filter_ts) };
        Ok(quote! {{
            (|| -> ::core::result::Result<
                #root::shamir_query_types::write::DeleteOp,
                #root::write::BuilderError,
            > {
                ::core::result::Result::Ok(#chain.build()?)
            })()
        }})
    }
}

impl UpsertMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        let mut chain = write_table_tokens(
            &self.table,
            quote! { #root::write::Upsert },
            quote! { table },
        );
        let key_ts = lower_doc_map(&self.key_doc, root);
        let val_ts = lower_doc_map(&self.value_doc, root);
        chain = quote! { #chain.key(#key_ts).value(#val_ts) };
        Ok(quote! {{
            (|| -> ::core::result::Result<
                #root::shamir_query_types::write::SetOp,
                #root::write::BuilderError,
            > {
                ::core::result::Result::Ok(#chain.scoped(::std::rc::Rc::clone(&(#scope))).build()?)
            })()
        }})
    }
}

impl CallMacro {
    pub(crate) fn to_tokens(&self, root: &TokenStream2) -> syn::Result<TokenStream2> {
        let name_expr = match &self.name {
            CallName::Ident(id) => {
                let s = unraw(id);
                quote! { #s }
            }
            CallName::Lit(lit) => quote! { #lit },
        };

        let args = &self.args;
        let params = quote! {
            ::std::vec::Vec::<#root::FilterValue>::from([#(
                ::std::convert::Into::<#root::FilterValue>::into(#args)
            ),*])
        };

        // The builder facade re-exports the query types used here.
        Ok(match &self.repo {
            Some(repo) => {
                let repo = unraw(repo);
                quote! { #root::CallOp::in_repo(#name_expr, #repo, #params) }
            }
            None => quote! { #root::CallOp::new(#name_expr, #params) },
        })
    }
}

impl QMacro {
    pub(crate) fn to_tokens(
        &self,
        root: &TokenStream2,
        scope: &TokenStream2,
    ) -> syn::Result<TokenStream2> {
        match self {
            QMacro::Read(qm) => qm.to_tokens(root, scope),
            QMacro::Insert(im) => im.to_tokens(root, scope),
            QMacro::Update(um) => um.to_tokens(root, scope),
            QMacro::Delete(dm) => dm.to_tokens(root, scope),
            QMacro::Upsert(um) => um.to_tokens(root, scope),
            QMacro::Call(cm) => cm.to_tokens(root),
        }
    }
}

fn field_path_tokens(field: &FieldPathAst) -> TokenStream2 {
    match field {
        FieldPathAst::Lit(lit) => quote! { #lit },
        FieldPathAst::Idents(segments) => segments_to_field_path(segments),
    }
}

fn unraw(ident: &Ident) -> String {
    let value = ident.to_string();
    value.strip_prefix("r#").unwrap_or(&value).to_owned()
}

/// The declared `as` label of one select item.
fn alias_of(item: &SelectItemAst) -> Option<&syn::Ident> {
    match item {
        SelectItemAst::All => None,
        SelectItemAst::Field { alias, .. } | SelectItemAst::CountAll { alias } => alias.as_ref(),
        SelectItemAst::BuiltinAgg { alias, .. }
        | SelectItemAst::AggFn { alias, .. }
        | SelectItemAst::Func { alias, .. } => Some(alias),
    }
}

/// Lower one item without its label; [`alias_of`] carries that one.
fn lower_select_item(item: &SelectItemAst, root: &TokenStream2) -> syn::Result<TokenStream2> {
    match item {
        SelectItemAst::All => Ok(quote! {
            #root::select::all()
        }),

        SelectItemAst::Field { segments, .. } => {
            let field = segments_to_field_path(segments);
            Ok(quote! {
                #root::select::field(&__q_scope, #field)?
            })
        }

        // Slot re-assigned to the declaration ordinal by the builder.
        SelectItemAst::CountAll { .. } => Ok(quote! {
            #root::select::count_all(0)
        }),

        SelectItemAst::BuiltinAgg {
            func,
            field_segments,
            ..
        } => {
            let field = segments_to_field_path(field_segments);
            let func_ident = syn::Ident::new(func, proc_macro2::Span::call_site());
            Ok(quote! {
                #root::select::#func_ident(&__q_scope, #field, 0)?
            })
        }

        SelectItemAst::AggFn {
            name,
            field_segments,
            ..
        } => {
            let field = segments_to_field_path(field_segments);
            Ok(quote! {
                #root::select::agg_fn(&__q_scope, #name, #field, 0)?
            })
        }

        SelectItemAst::Func { name, args, .. } => Ok(quote! {
            #root::select::func(#name, #args, 0)
        }),
    }
}

pub(crate) fn q_macro(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as MacroInput<QMacro>);
    match input.value.to_tokens(&input.root, &input.scope) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Render a parsed [`QMacro`] to its expansion string (unit-test helper).
#[cfg(test)]
pub(crate) fn render(qm: &QMacro) -> syn::Result<String> {
    qm.to_tokens(&quote! { ::shamir_query_builder }, &quote! { __scope })
        .map(|ts| ts.to_string())
}
