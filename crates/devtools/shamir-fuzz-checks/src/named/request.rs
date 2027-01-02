use shamir_query_named::server::{parse, parse_with_draft, Names, RepoNames, Wanted};
use shamir_query_named::{NamedError, NamedErrorKind};
use shamir_query_types::wire::preflight::decode_db_request;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

/// The fixed dictionary of every repository, with every width of a storage key.
const FIELDS: [(&str, u64); 12] = [
    ("_id", 1),
    ("id", 2),
    ("name", 3),
    ("age", 4),
    ("email", 5),
    ("address", 6),
    ("tags", 7),
    ("total", 8),
    ("body", 9),
    ("city", 300),
    ("zip", 70_000),
    ("note", 1 << 33),
];

/// `parse`: no panic, a refusal has a place, the text stays within the depth
/// bound, and what is accepted lowers to bytes the server's decoder takes.
pub fn check(data: &[u8]) -> bool {
    let request = match parse_with_draft(data) {
        Ok((request, _)) => request,
        Err(error) => {
            placed(&error);
            assert!(parse(data).is_err(), "the two parsers disagree");
            return false;
        }
    };
    assert!(nesting(data) <= MAX_RAW_WIRE_DEPTH, "accepted too deep");
    let _ = (request.op(), request.db(), request.changes());
    let _ = (request.administers(), request.operation(&[0]));

    // With an id for every name the request has to lower.
    let all = names(request.wanted(), |index, _| Some(index as u64 + 1));
    let bytes = request
        .encode(&all)
        .unwrap_or_else(|error| panic!("an accepted request does not lower: {error}"));
    taken(&bytes);
    let _ = request.reply_plan(&all);

    // With a fixed dictionary a write of another name is refused.
    let fixed = names(request.wanted(), |_, name| {
        let found = FIELDS.iter().find(|(known, _)| *known == name);
        found.map(|(_, id)| *id)
    });
    match request.encode(&fixed) {
        Ok(bytes) => taken(&bytes),
        Err(error) => {
            assert_eq!(error.kind, NamedErrorKind::Name, "{error}");
            placed(&error);
        }
    }
    true
}

fn names(wanted: &Wanted, id: impl Fn(usize, &str) -> Option<u64>) -> Names {
    let mut names = Names::new();
    for (repo, fields) in &wanted.repos {
        let ids: Vec<(String, u64)> = fields
            .keys()
            .enumerate()
            .filter_map(|(index, name)| Some((name.clone(), id(index, name)?)))
            .collect();
        names.insert(repo.clone(), RepoNames::new([7; 16], ids));
    }
    names
}

fn taken(bytes: &[u8]) {
    if let Err(error) = decode_db_request(bytes) {
        panic!("the server refuses the lowered request: {error}");
    }
}

fn placed(error: &NamedError) {
    assert!(error.path.starts_with('$'), "no place: {error}");
    assert_ne!(error.kind, NamedErrorKind::Internal, "{error}");
}

/// The deepest nesting of arrays and objects of a JSON text.
fn nesting(text: &[u8]) -> usize {
    let (mut depth, mut deepest) = (0_usize, 0);
    let (mut quoted, mut escaped) = (false, false);
    for byte in text {
        if quoted {
            quoted = escaped || *byte != b'"';
            escaped = !escaped && *byte == b'\\';
            continue;
        }
        match byte {
            b'"' => quoted = true,
            b'[' | b'{' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}
