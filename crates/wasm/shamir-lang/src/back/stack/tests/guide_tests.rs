//! The language examples of the functions guide against the stack budget.

use super::bound_tests::need;

const GUIDE: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../docs/guide-docs/guide/05-functions.md"
));

/// The modules of the guide's `text` blocks.
fn guide_modules() -> Vec<String> {
    let mut modules = Vec::new();
    let mut open: Option<(bool, String)> = None;
    for line in GUIDE.lines() {
        if let Some(info) = line.strip_prefix("```") {
            match open.take() {
                Some((true, source)) if source.contains("@entry") => modules.push(source),
                Some(_) => {}
                None => open = Some((info.trim() == "text", String::new())),
            }
        } else if let Some((_, source)) = open.as_mut() {
            source.push_str(line);
            source.push('\n');
        }
    }
    modules
}

#[test]
fn the_guide_examples_need_a_small_part_of_the_budget() {
    let modules = guide_modules();
    assert!(modules.len() >= 4, "{}", modules.len());
    for source in &modules {
        let needed = need(source);
        assert!(needed <= 16 * 1024, "{needed} bytes: {source}");
    }
}
