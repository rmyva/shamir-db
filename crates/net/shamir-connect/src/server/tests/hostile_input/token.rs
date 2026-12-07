use crate::server::tests::hostile_input::support::{
    assert_id_matches_text, assert_parsed_matches_segments, hex_clipped, watch, XorShift64,
};
use crate::server::token::format::{
    encode_token, generate_token_parts, parse_token, TokenId, TokenParseError, TOKEN_LEN,
};

const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

// Fixed typed identifier used as the seed for every token and ID decoder case.
const FIXED_ID: TokenId = TokenId([
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54, 0x32, 0x10,
]);

fn assert_parse_case(
    case: &str,
    input: Vec<u8>,
    seed: &[u8],
    seed_id: TokenId,
    seed_secret: &[u8; 32],
) {
    let diagnostic = format!("case={case} input_hex={}", hex_clipped(&input));
    let parser_input = input.clone();
    match watch(case, &input, move || parse_token(&parser_input)) {
        Err(error) => assert_eq!(error, TokenParseError, "{diagnostic}"),
        Ok(parsed) => {
            if input.as_slice() == seed {
                assert_eq!(parsed.id, seed_id, "{diagnostic}");
                assert_eq!(parsed.secret.as_bytes(), seed_secret, "{diagnostic}");
            }
            let canonical = encode_token(&parsed.id, &parsed.secret);
            assert_eq!(canonical.as_bytes(), input.as_slice(), "{diagnostic}");
            assert_parsed_matches_segments(
                &input,
                &parsed.id.0,
                parsed.secret.as_bytes(),
                &diagnostic,
            );
            let canonical_bytes = canonical.as_bytes().to_vec();
            let parser_input = canonical_bytes.clone();
            let reparsed = watch(
                "accepted token value verification",
                &canonical_bytes,
                move || parse_token(&parser_input),
            )
            .unwrap_or_else(|error| {
                panic!("{diagnostic} encoded accepted token reparses failed: {error}")
            });
            assert_eq!(reparsed.id, parsed.id, "{diagnostic}");
            assert_eq!(
                reparsed.secret.as_bytes(),
                parsed.secret.as_bytes(),
                "{diagnostic}"
            );
        }
    }
}

#[test]
fn hostile_token_parser_inputs() {
    let (_, seed_secret) = generate_token_parts().expect("real token secret material");
    let seed_id = FIXED_ID;
    let identifier = seed_id.to_b64();
    let seed = encode_token(&seed_id, &seed_secret).as_bytes().to_vec();
    assert_eq!(
        seed.len(),
        TOKEN_LEN,
        "case=seed encoded length input_hex={}",
        hex_clipped(&seed)
    );
    let seed_copy = seed.clone();
    let decoded =
        watch("seed round trip", &seed, move || parse_token(&seed_copy)).unwrap_or_else(|error| {
            panic!(
                "seed control input_hex={} parse failed: {error}",
                hex_clipped(&seed)
            )
        });
    assert_eq!(
        decoded.id,
        seed_id,
        "seed control input_hex={}",
        hex_clipped(&seed)
    );
    assert_eq!(
        decoded.secret.as_bytes(),
        seed_secret.as_bytes(),
        "seed control input_hex={}",
        hex_clipped(&seed)
    );
    assert_eq!(
        encode_token(&decoded.id, &decoded.secret).as_bytes(),
        seed,
        "seed control canonical oracle input_hex={}",
        hex_clipped(&seed)
    );
    assert_eq!(&seed[5..27], identifier.as_bytes());

    for length in 0..TOKEN_LEN {
        assert_parse_case(
            &format!("prefix length={length}"),
            seed[..length].to_vec(),
            &seed,
            seed_id,
            seed_secret.as_bytes(),
        );
    }
    for (label, input) in [
        ("excess byte", [seed.as_slice(), &[seed[0]]].concat()),
        ("trailing byte", [seed.as_slice(), &[seed[1]]].concat()),
        ("trailing data", [seed.as_slice(), b"junk"].concat()),
    ] {
        assert_parse_case(label, input, &seed, seed_id, seed_secret.as_bytes());
    }

    for offset in 0..TOKEN_LEN {
        for byte in [0x00, 0xff, 0x7f, 0x80] {
            let mut input = seed.clone();
            input[offset] = byte;
            assert_parse_case(
                &format!("invalid byte offset={offset} byte={byte:02x}"),
                input,
                &seed,
                seed_id,
                seed_secret.as_bytes(),
            );
        }
    }

    for offset in 0..TOKEN_LEN {
        for byte in [b'=', b'+', b'/', b' ', b'\t', b'\r', b'\n'] {
            if seed[offset] == byte {
                continue;
            }
            let mut input = seed.clone();
            input[offset] = byte;
            let diagnostic = format!(
                "forbidden separator/whitespace offset={offset} byte={:02x} input_hex={}",
                byte,
                hex_clipped(&input)
            );
            let parser_input = input.clone();
            match watch("forbidden separator/whitespace", &input, move || {
                parse_token(&parser_input)
            }) {
                Err(error) => assert_eq!(error, TokenParseError, "{diagnostic}"),
                Ok(parsed) => panic!(
                    "{diagnostic} accepted parsed id={:?} secret_len={}",
                    parsed.id.0,
                    parsed.secret.as_bytes().len()
                ),
            }
        }
    }

    for offset in 0..TOKEN_LEN {
        for replacement in ALPHABET {
            if seed[offset] == *replacement {
                continue;
            }
            let mut input = seed.clone();
            input[offset] = *replacement;
            assert_parse_case(
                &format!("alphabet replacement offset={offset} byte={replacement:02x}"),
                input,
                &seed,
                seed_id,
                seed_secret.as_bytes(),
            );
        }
    }

    let mut random = XorShift64::new(0x7e57_1a11_d00d_f00d);
    for sample in 0..256 {
        let length = (random.next() as usize) % 160;
        let mut input = vec![0; length];
        random.fill(&mut input);
        assert_parse_case(
            &format!("random sample={sample}"),
            input,
            &seed,
            seed_id,
            seed_secret.as_bytes(),
        );
    }
}

#[test]
fn hostile_token_id_decoder_inputs() {
    let id = FIXED_ID;
    let text = id.to_b64();
    let parse_text = text.clone();
    let decoded = match watch("id round trip", text.as_bytes(), move || {
        TokenId::from_b64(&parse_text)
    }) {
        Ok(decoded) => decoded,
        Err(error) => panic!(
            "id round trip input_hex={} decode failed: {error}",
            hex_clipped(text.as_bytes())
        ),
    };
    assert_eq!(
        decoded,
        id,
        "id round trip input_hex={}",
        hex_clipped(text.as_bytes())
    );

    // Every proper prefix (0..22 bytes) of the canonical encoded ID must be rejected.
    for length in 0..22usize {
        let input_bytes = text.as_bytes()[..length].to_vec();
        let input = match String::from_utf8(input_bytes) {
            Ok(text) => text,
            Err(error) => panic!(
                "case=id prefix length={length} input_hex={} not UTF-8: {error}",
                hex_clipped(error.as_bytes())
            ),
        };
        let parser_input = input.clone();
        let diagnostic = format!(
            "case=id prefix length={length} input_hex={}",
            hex_clipped(input.as_bytes())
        );
        match watch(
            &format!("id prefix length={length}"),
            input.as_bytes(),
            move || TokenId::from_b64(&parser_input),
        ) {
            Err(error) => assert_eq!(error, TokenParseError, "{diagnostic}"),
            Ok(decoded) => panic!("{diagnostic} accepted decoded={:?}", decoded.0),
        }
    }
    // Explicit common-length cases retained alongside the prefix sweep.
    for length in [21usize, 23] {
        let mut input_bytes = if length == 21 {
            text.as_bytes()[..21].to_vec()
        } else {
            text.as_bytes().to_vec()
        };
        if length == 23 {
            input_bytes.push(*text.as_bytes().last().expect("encoded ID text is nonempty"));
        }
        let input = String::from_utf8(input_bytes).unwrap_or_else(|error| {
            panic!(
                "case=id length={length} offset={} input_hex={} not UTF-8: {error}",
                error.utf8_error().valid_up_to(),
                hex_clipped(error.as_bytes())
            )
        });
        let parser_input = input.clone();
        let diagnostic = format!(
            "case=id length={length} input_hex={}",
            hex_clipped(input.as_bytes())
        );
        match watch(
            &format!("id length={length}"),
            input.as_bytes(),
            move || TokenId::from_b64(&parser_input),
        ) {
            Err(error) => assert_eq!(error, TokenParseError, "{diagnostic}"),
            Ok(decoded) => panic!(
                "{diagnostic} accepted decoded={:?} bytes={}",
                decoded.0,
                hex_clipped(&decoded.0)
            ),
        }
    }
    for offset in 0..text.len() {
        for byte in [
            0x00u8, 0xff, 0x7f, 0x80, b'=', b'+', b'/', b' ', b'\t', b'\r', b'\n',
        ] {
            let mut input = text.as_bytes().to_vec();
            input[offset] = byte;
            // from_b64 only accepts &str, so non-UTF-8 replacements (0xff/0x80)
            // cannot reach it; the UTF-8-representable bytes still assert rejection.
            let Ok(altered) = String::from_utf8(input.clone()) else {
                continue;
            };
            let diagnostic = format!(
                "offset={offset} byte={byte:02x} input_hex={}",
                hex_clipped(&input)
            );
            let parser_input = altered.clone();
            match watch(
                &format!("id byte replacement offset={offset} byte={byte:02x}"),
                &input,
                move || TokenId::from_b64(&parser_input),
            ) {
                Err(error) => assert_eq!(error, TokenParseError, "{diagnostic}"),
                Ok(decoded) => panic!("{diagnostic} accepted decoded={:?}", decoded.0),
            }
        }
    }
    for offset in 0..text.len() {
        for replacement in ALPHABET {
            if text.as_bytes()[offset] == *replacement {
                continue;
            }
            let mut input = text.as_bytes().to_vec();
            input[offset] = *replacement;
            let altered = String::from_utf8(input.clone())
                .unwrap_or_else(|error| panic!("offset={offset} byte={replacement:02x} input_hex={} replacement is UTF-8: {error}", hex_clipped(&input)));
            match watch(
                &format!("id alphabet replacement offset={offset} byte={replacement:02x}"),
                &input,
                move || TokenId::from_b64(&altered),
            ) {
                Err(error) => assert_eq!(
                    error,
                    TokenParseError,
                    "offset={offset} byte={replacement:02x} input_hex={}",
                    hex_clipped(&input)
                ),
                Ok(decoded) => {
                    let reencoded = decoded.to_b64();
                    assert_id_matches_text(
                        &input,
                        &decoded.0,
                        &format!(
                            "independent decode oracle offset={offset} byte={replacement:02x} input_hex={}",
                            hex_clipped(&input)
                        ),
                    );
                    assert_eq!(
                        reencoded.as_bytes(),
                        input.as_slice(),
                        "canonical-tail oracle offset={offset} byte={replacement:02x} input_hex={}",
                        hex_clipped(&input)
                    );
                }
            }
        }
    }
}
