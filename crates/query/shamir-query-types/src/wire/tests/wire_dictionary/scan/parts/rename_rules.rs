/// serde RenameRule behavior, matching serde_derive-1.0.229.
const RENAME_RULES: &[&str] = &[
    "lowercase",
    "UPPERCASE",
    "PascalCase",
    "camelCase",
    "snake_case",
    "SCREAMING_SNAKE_CASE",
    "kebab-case",
    "SCREAMING-KEBAB-CASE",
];

/// Validate a `rename_all` value against serde's exact rule table; an
/// unknown value is a scan ERROR (serde_derive rejects it at compile time,
/// so it can never legitimately reach the wire).
pub(in super::super) fn check_rename_rule(rule: Option<&str>, errs: &mut Vec<String>) {
    if let Some(r) = rule {
        if !RENAME_RULES.contains(&r) {
            errs.push(format!(
                "unknown rename_all rule `{r}` — serde supports {RENAME_RULES:?}"
            ));
        }
    }
}

/// case.rs `RenameRule::apply_to_field`.
fn apply_to_field(field: &str, rule: &str) -> String {
    match rule {
        // None | LowerCase | SnakeCase → unchanged
        "lowercase" | "snake_case" => field.to_string(),
        "UPPERCASE" => field.to_ascii_uppercase(),
        "SCREAMING_SNAKE_CASE" => field.to_ascii_uppercase(),
        "PascalCase" => {
            let mut pascal = String::new();
            let mut capitalize = true;
            for ch in field.chars() {
                if ch == '_' {
                    capitalize = true;
                } else if capitalize {
                    pascal.push(ch.to_ascii_uppercase());
                    capitalize = false;
                } else {
                    pascal.push(ch);
                }
            }
            pascal
        }
        "camelCase" => {
            let pascal = apply_to_field(field, "PascalCase");
            let mut c = pascal.chars();
            match c.next() {
                Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
        "kebab-case" => field.replace('_', "-"),
        // ScreamingSnakeCase.apply_to_field(f).replace('_', "-")
        "SCREAMING-KEBAB-CASE" => field.to_ascii_uppercase().replace('_', "-"),
        _ => field.to_string(), // unknown: check_rename_rule already errors
    }
}

/// case.rs `RenameRule::apply_to_variant`.
fn apply_to_variant(variant: &str, rule: &str) -> String {
    match rule {
        // None | PascalCase → unchanged
        "PascalCase" => variant.to_string(),
        "lowercase" => variant.to_ascii_lowercase(),
        "UPPERCASE" => variant.to_ascii_uppercase(),
        "camelCase" => {
            let mut c = variant.chars();
            match c.next() {
                Some(f) => f.to_lowercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        }
        "snake_case" => {
            let mut snake = String::new();
            for (i, ch) in variant.char_indices() {
                if i > 0 && ch.is_uppercase() {
                    snake.push('_');
                }
                snake.push(ch.to_ascii_lowercase());
            }
            snake
        }
        "SCREAMING_SNAKE_CASE" => apply_to_variant(variant, "snake_case").to_ascii_uppercase(),
        "kebab-case" => apply_to_variant(variant, "snake_case").replace('_', "-"),
        "SCREAMING-KEBAB-CASE" => {
            apply_to_variant(variant, "SCREAMING_SNAKE_CASE").replace('_', "-")
        }
        _ => variant.to_string(), // unknown: check_rename_rule already errors
    }
}

/// Wire name for a FIELD: `rename` (or the deserialize value of a
/// directional rename) wins, else the FIELD rename rule.
pub(in super::super) fn field_wire(name: &str, rename: Option<&str>, rule: Option<&str>) -> String {
    match rename {
        Some(r) => r.to_string(),
        None => match rule {
            Some(r) => apply_to_field(name, r),
            None => name.to_string(),
        },
    }
}

/// Wire name for a VARIANT: same precedence, VARIANT rename rule.
pub(in super::super) fn variant_wire(
    name: &str,
    rename: Option<&str>,
    rule: Option<&str>,
) -> String {
    match rename {
        Some(r) => r.to_string(),
        None => match rule {
            Some(r) => apply_to_variant(name, r),
            None => name.to_string(),
        },
    }
}

pub(in super::super) fn shape_of_fields(fields: &syn::Fields) -> &'static str {
    match fields {
        syn::Fields::Unit => "unit",
        syn::Fields::Unnamed(u) if u.unnamed.len() == 1 => "newtype",
        syn::Fields::Unnamed(_) => "tuple",
        syn::Fields::Named(_) => "struct",
    }
}
