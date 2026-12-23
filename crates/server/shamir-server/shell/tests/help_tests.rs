//! The help lines and the grammar say the same: every command and every long
//! option is listed, and nothing else is.

use clap::{Command, CommandFactory};

use super::INTERACTIVE_HELP;
use crate::shell::parser::grammar::CommandArgs;

/// Lines of the help that are not grammar commands.
const LOOP_WORDS: [&str; 2] = ["quit", "exit"];

/// `(command path, long options)` of every command the grammar accepts.
fn grammar_leaves(command: &Command, path: &str, out: &mut Vec<(String, Vec<String>)>) {
    let mut children = command
        .get_subcommands()
        .filter(|child| child.get_name() != "help")
        .peekable();
    if children.peek().is_none() {
        let longs = command
            .get_arguments()
            .filter_map(|arg| arg.get_long())
            .map(|long| format!("--{long}"))
            .collect();
        out.push((path.to_owned(), longs));
        return;
    }
    for child in children {
        let next = format!("{path} {}", child.get_name());
        grammar_leaves(child, next.trim_start(), out);
    }
}

/// The ` | ` separated segments of the command lines.
fn help_segments() -> Vec<&'static str> {
    INTERACTIVE_HELP
        .lines()
        .skip(1)
        .take_while(|line| line.starts_with("  "))
        .flat_map(|line| line.trim_start().split(" | "))
        .collect()
}

/// The leading command words of a segment.
fn segment_path(segment: &str) -> String {
    segment
        .split_whitespace()
        .take_while(|word| {
            !word.starts_with('-') && word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn every_command_and_option_is_in_the_help() {
    let mut leaves = Vec::new();
    grammar_leaves(&CommandArgs::command(), "", &mut leaves);
    assert!(leaves.len() > 100, "only {} commands found", leaves.len());

    let segments = help_segments();
    for (path, longs) in &leaves {
        let segment = segments
            .iter()
            .find(|segment| segment_path(segment) == *path)
            .unwrap_or_else(|| panic!("the help does not list `{path}`"));
        for long in longs {
            assert!(
                segment
                    .split_whitespace()
                    .any(|word| word.trim_matches(['[', ']']) == long),
                "the help line of `{path}` lacks {long}"
            );
        }
    }
}

#[test]
fn the_help_lists_no_unknown_command() {
    let mut leaves = Vec::new();
    grammar_leaves(&CommandArgs::command(), "", &mut leaves);

    for segment in help_segments() {
        let path = segment_path(segment);
        if LOOP_WORDS.contains(&path.as_str()) {
            continue;
        }
        assert!(
            leaves.iter().any(|(known, _)| *known == path),
            "the help lists `{path}`, which the grammar does not accept"
        );
    }
}
