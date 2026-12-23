//! Codec-call AST evidence and tracked-test-file access (moved verbatim from
//! the former `core/named_only.rs`).

use std::path::{Path, PathBuf};

use std::process::Command;
use syn::visit::Visit;

struct CodecCallEvidence<'a> {
    type_name: &'a str,
    type_seen: bool,
    encode_calls: usize,
    decode_calls: usize,
}

/// What the previously walked token was, so a codec ident directly preceded
/// by a `.` (method call) or by the `fn` keyword (a definition) is never
/// counted as a call-site.
#[derive(Clone, Copy)]
enum PrevToken {
    Fn,
    Dot,
    Other,
}

impl<'ast> Visit<'ast> for CodecCallEvidence<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if path
            .segments
            .iter()
            .any(|segment| segment.ident == self.type_name)
        {
            self.type_seen = true;
        }
        syn::visit::visit_path(self, path);
    }

    fn visit_item(&mut self, item: &'ast syn::Item) {
        // A `use` import is an item path, never codec evidence: its segments
        // must not satisfy the type-identifier requirement, exactly as the
        // production message below documents.
        if matches!(item, syn::Item::Use(_)) {
            return;
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // Macro bodies are opaque `proc_macro2` token trees on `syn::Macro`:
        // tokenization never preserves comments, and every string literal is
        // a single `Literal` token whose interior text can never surface as
        // `Ident` tokens. The trees are therefore walked recursively and
        // directly with the public `syn::buffer::TokenBuffer` / `Cursor`
        // API (the crate has no direct `proc_macro2` dependency, so token
        // kinds are classified through `Cursor::{ident, punct, literal,
        // any_group}` and delimiters are compared via their `Debug` text).
        self.walk_tokens(
            false,
            true,
            syn::buffer::TokenBuffer::new2(mac.tokens.clone()).begin(),
        );
        syn::visit::visit_macro(self, mac);
    }

    fn visit_expr(&mut self, expr: &'ast syn::Expr) {
        if let syn::Expr::Call(call) = expr {
            if let syn::Expr::Path(path) = call.func.as_ref() {
                if let Some(segment) = path.path.segments.last() {
                    if segment.ident == "wire_encode" {
                        self.encode_calls += 1;
                    } else if segment.ident == "wire_decode" {
                        self.decode_calls += 1;
                    }
                }
            }
        }
        syn::visit::visit_expr(self, expr);
    }
}

impl CodecCallEvidence<'_> {
    /// Recursive token-tree walk over one cursor scope. `in_use` suppresses
    /// evidence inside a `use a::{b::Type, c};` import statement so it never
    /// yields type or call evidence; `item_start` marks the positions where a
    /// `use` token actually begins an item (first token of the stream, after
    /// `;`, after a closing brace, or after a visibility token such as
    /// `pub` / `pub(crate)`). A brace group is entered with item-start true
    /// and makes the outer next token an item start; a parenthesis group is
    /// entered with item-start false unless it is the parenthesized
    /// restriction of a `pub` (then the outer next token stays an item
    /// start); a bracket group is entered with item-start false, but after a
    /// bracket group that follows the attribute `#` the outer next token is
    /// an item start.
    fn walk_tokens(&mut self, in_use: bool, item_start: bool, cursor: syn::buffer::Cursor<'_>) {
        let mut cursor = cursor;
        let mut in_use = in_use;
        let mut item_start = item_start;
        // Visibility state: set when a `pub` ident is seen and captured
        // BEFORE being cleared, so a following `pub(crate)` parenthesis
        // group is recognized as its parenthesized restriction.
        let mut pub_pending = false;
        // Set by the attribute `#` punct: a following bracket group makes
        // the outer next token an item start.
        let mut pound_pending = false;
        let mut previous = PrevToken::Other;
        while !cursor.eof() {
            if let Some((ident, rest)) = cursor.ident() {
                let name = ident.to_string();
                if name == "use" && item_start {
                    // A `use` item inside a macro token stream: its tokens
                    // never count as evidence until the closing `;`.
                    in_use = true;
                    previous = PrevToken::Other;
                    item_start = false;
                    pub_pending = false;
                    cursor = rest;
                } else if in_use {
                    previous = PrevToken::Other;
                    item_start = false;
                    pub_pending = false;
                    cursor = rest;
                } else {
                    if name == self.type_name {
                        self.type_seen = true;
                    }
                    if (name == "wire_encode" || name == "wire_decode")
                        && !matches!(previous, PrevToken::Fn | PrevToken::Dot)
                    {
                        if let Some(after_arguments) = self.call_arguments_after(rest) {
                            if name == "wire_encode" {
                                self.encode_calls += 1;
                            } else {
                                self.decode_calls += 1;
                            }
                            cursor = after_arguments;
                            previous = PrevToken::Other;
                            item_start = false;
                            continue;
                        }
                    }
                    previous = if name == "fn" {
                        PrevToken::Fn
                    } else {
                        PrevToken::Other
                    };
                    if name == "pub" {
                        // A visibility token is followed by either an item
                        // keyword or a `pub(crate)`-style parenthesis group,
                        // both of which keep the next `use` an item start.
                        item_start = true;
                        pub_pending = true;
                    } else {
                        item_start = false;
                        pub_pending = false;
                    }
                    cursor = rest;
                }
            } else if let Some((punct, rest)) = cursor.punct() {
                if punct.as_char() == ';' {
                    // The import statement ends here: suppression must not
                    // leak into the following item.
                    in_use = false;
                    item_start = true;
                    pub_pending = false;
                } else {
                    item_start = false;
                    pub_pending = false;
                }
                previous = if punct.as_char() == '#' {
                    pound_pending = true;
                    PrevToken::Other
                } else if punct.as_char() == '.' {
                    PrevToken::Dot
                } else {
                    PrevToken::Other
                };
                if punct.as_char() != ';' {
                    item_start = false;
                }
                cursor = rest;
            } else if let Some((literal, rest)) = cursor.literal() {
                // A string literal is one `Literal` token: its interior text
                // is never `Ident` tokens, so it yields no evidence.
                let _ = literal;
                previous = PrevToken::Other;
                item_start = false;
                pub_pending = false;
                cursor = rest;
            } else if let Some((inside, delimiter, _span, after)) = cursor.any_group() {
                // Group handling follows the exact item-start rule per
                // delimiter: brace groups are item contexts, parenthesis
                // groups are not (except a `pub(...)` restriction), bracket
                // groups are not (but after an attribute `#` they make the
                // outer next token an item start).
                let delimiter_text = format!("{delimiter:?}");
                let was_pub_pending = pub_pending;
                pub_pending = false;
                let next_item_start;
                if delimiter_text == "Brace" {
                    self.walk_tokens(in_use, true, inside);
                    // A closing brace always starts a fresh item context.
                    next_item_start = true;
                } else if delimiter_text == "Parenthesis" {
                    // Only a `pub(...)` restriction keeps the outer next
                    // token an item start (`pub(crate) use` stays an item).
                    self.walk_tokens(in_use, false, inside);
                    next_item_start = was_pub_pending;
                } else if delimiter_text == "Bracket" {
                    self.walk_tokens(in_use, false, inside);
                    // An attribute group `#[...]` is followed by an item.
                    next_item_start = pound_pending;
                } else {
                    // None-delimited group: opaque to the item rule.
                    self.walk_tokens(in_use, false, inside);
                    next_item_start = false;
                }
                pound_pending = false;
                previous = PrevToken::Other;
                item_start = next_item_start;
                cursor = after;
            } else {
                // Lifetimes and any other entry kind: step past them. The
                // tree itself is opaque to the evidence rules.
                match cursor.token_tree() {
                    Some((_tree, rest)) => {
                        previous = PrevToken::Other;
                        cursor = rest;
                    }
                    None => break,
                }
            }
        }
    }

    /// Given a cursor positioned right after a `wire_encode`/`wire_decode`
    /// ident, decide whether real call arguments follow and, if they do,
    /// walk them for evidence and return the cursor past the parenthesis
    /// group. A call is only counted when the ident is followed either
    /// directly by a parenthesis group or by a `::< ... >` turbofish of
    /// balanced angle tokens followed by a parenthesis group.
    fn call_arguments_after<'a>(
        &mut self,
        cursor: syn::buffer::Cursor<'a>,
    ) -> Option<syn::buffer::Cursor<'a>> {
        // Direct parenthesis group: `wire_encode( ... )`.
        if let Some((inside, delimiter, _span, after)) = cursor.any_group() {
            if format!("{delimiter:?}") == "Parenthesis" {
                self.walk_tokens(false, true, inside);
                return Some(after);
            }
            return None;
        }
        // Turbofish: `wire_encode :: < balanced angle tokens > ( ... )`.
        let (first_colon, rest) = cursor.punct()?;
        if first_colon.as_char() != ':' {
            return None;
        }
        // proc_macro2 marks a punctuation token `Joint` exactly when it is
        // immediately followed by another punctuation token (no whitespace
        // in between), so in `::<` the first colon (immediately followed by
        // the second colon) is `Joint`, and the second colon (immediately
        // followed by the `<` punctuation) is `Joint` as well.
        if format!("{:?}", first_colon.spacing()) != "Joint" {
            return None;
        }
        let (second_colon, rest) = rest.punct()?;
        if second_colon.as_char() != ':' {
            return None;
        }
        let (open_angle, rest) = rest.punct()?;
        if open_angle.as_char() != '<' {
            return None;
        }
        let mut rest = rest;
        let mut depth = 1_usize;
        // Adjacency context for codec idents inside the angle tokens, so a
        // nested `fn wire_encode` definition or `.wire_decode(...)` method
        // call inside the turbofish is never counted.
        let mut previous = PrevToken::Other;
        loop {
            if rest.eof() {
                return None;
            }
            if let Some((punct, after)) = rest.punct() {
                // A joint `-` immediately followed by `>` is the return-type
                // arrow, not a closing angle: consume both tokens as one
                // arrow without changing the angle depth, so a nested type
                // such as `PhantomData<fn() -> Mood>` keeps scanning.
                if punct.as_char() == '-' && format!("{:?}", punct.spacing()) == "Joint" {
                    if let Some((next_punct, after_arrow)) = after.punct() {
                        if next_punct.as_char() == '>' {
                            previous = PrevToken::Other;
                            rest = after_arrow;
                            continue;
                        }
                    }
                }
                match punct.as_char() {
                    '<' => depth += 1,
                    '>' => {
                        depth -= 1;
                        if depth == 0 {
                            // The turbofish must be followed by a parenthesis
                            // group for the ident to be a real call-site.
                            if let Some((inside, delimiter, _span, after_group)) = after.any_group()
                            {
                                if format!("{delimiter:?}") == "Parenthesis" {
                                    self.walk_tokens(false, true, inside);
                                    return Some(after_group);
                                }
                            }
                            return None;
                        }
                    }
                    _ => {}
                }
                previous = if punct.as_char() == '.' {
                    PrevToken::Dot
                } else {
                    PrevToken::Other
                };
                rest = after;
            } else if let Some((ident, after)) = rest.ident() {
                let name = ident.to_string();
                // Type arguments inside the turbofish still count as
                // requested-type identifier occurrences.
                if name == self.type_name {
                    self.type_seen = true;
                }
                // A codec call inside the angle tokens is detected exactly
                // like an outer one: recurse into its arguments (direct or
                // turbofish form) and skip the consumed group while keeping
                // the outer angle depth intact.
                if (name == "wire_encode" || name == "wire_decode")
                    && !matches!(previous, PrevToken::Fn | PrevToken::Dot)
                {
                    if let Some(after_arguments) = self.call_arguments_after(after) {
                        if name == "wire_encode" {
                            self.encode_calls += 1;
                        } else {
                            self.decode_calls += 1;
                        }
                        rest = after_arguments;
                        previous = PrevToken::Other;
                        continue;
                    }
                }
                previous = if name == "fn" {
                    PrevToken::Fn
                } else {
                    PrevToken::Other
                };
                rest = after;
            } else if let Some((_literal, after)) = rest.literal() {
                previous = PrevToken::Other;
                rest = after;
            } else if let Some((inside, _delimiter, _span, after)) = rest.any_group() {
                self.walk_tokens(false, true, inside);
                previous = PrevToken::Other;
                rest = after;
            } else {
                let (_tree, after) = rest.token_tree()?;
                previous = PrevToken::Other;
                rest = after;
            }
        }
    }
}

/// Source-aware proof-boundary evidence: the requested type must occur as a
/// Rust identifier (a `syn` path segment — plus identifier tokens found by a
/// recursive walk of the `proc_macro2` token trees on `syn::Macro`, through
/// the public `syn::buffer::TokenBuffer` / `Cursor` API; never a comment or
/// string literal, since comments are absent from tokens and string literals
/// are single `Literal` tokens) and `wire_encode`/`wire_decode` must occur as
/// real call-sites whose ident token is neither preceded by `.` (method
/// call) nor by `fn` (a definition) and is followed either directly by a
/// parenthesis group or by a `::< ... >` turbofish of balanced angle tokens
/// followed by a parenthesis group — including calls appearing only inside
/// macro invocations in item, statement or expression position, where every
/// group is inspected recursively. Qualified paths and turbofish forms
/// count, while a `use` import — at the top level or inside a macro token
/// stream — is excluded from type evidence, a `.` method call is never a
/// counted call, and a `fn wire_encode`/`fn wire_decode` definition is a
/// function item, not a call. This stays textual/AST-only and is not a
/// runtime semantics proof. Parse failure fails closed.
pub(super) fn validate_codec_call_evidence(
    label: &str,
    name: &str,
    test_path: &str,
    text: &str,
) -> Result<(), String> {
    let ast = syn::parse_file(text).map_err(|error| {
        format!(
            "{label} drift proof {name} at {test_path}: test file does not parse as Rust: {error}"
        )
    })?;
    let mut checks = CodecCallEvidence {
        type_name: name,
        type_seen: false,
        encode_calls: 0,
        decode_calls: 0,
    };
    checks.visit_file(&ast);
    if checks.type_seen && checks.encode_calls > 0 && checks.decode_calls > 0 {
        return Ok(());
    }
    Err(format!(
        "{label} drift proof {name} at {test_path} must reference the type `{name}` as a Rust identifier and contain real wire_encode and wire_decode call-sites; comments, string literals, and `use` imports do not count"
    ))
}

pub(super) fn repository_root() -> Result<PathBuf, String> {
    let output = Command::new("git")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|error| format!("cannot locate repository root: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "cannot locate repository root: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(PathBuf::from(
        String::from_utf8_lossy(&output.stdout).trim(),
    ))
}

pub(super) fn tracked_test_file(root: &Path, relative: &str) -> Result<Option<String>, String> {
    let relative_path = Path::new(relative);
    if relative_path.is_absolute()
        || relative_path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(format!(
            "invalid repository-relative drift test path {relative}"
        ));
    }
    let listed = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-files", "--error-unmatch", "--"])
        .arg(relative)
        .output()
        .map_err(|error| format!("cannot verify tracked drift test {relative}: {error}"))?;
    if !listed.status.success() {
        return Ok(None);
    }
    std::fs::read_to_string(root.join(relative))
        .map(Some)
        .map_err(|error| format!("cannot read tracked drift test {relative}: {error}"))
}
