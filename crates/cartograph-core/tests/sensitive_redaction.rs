//! `redact()` removes everything `found_in()` flags (issue #217).
//!
//! The two disagreed in two ways. A private key block was found by checking
//! the whole text and redacted by checking one token at a time, so no token
//! matched and the key went through unchanged. A path with a space in a
//! directory name was redacted only up to the space, and a home path whose
//! account name holds a space was not found at all.
//!
//! Key shapes and machine paths are assembled at runtime, as `sensitive.rs`'s
//! own tests do: QG-005 scans tracked files for exactly these forms.

use cartograph_core::sensitive::{REDACTED, Sensitive, found_in, redact};

fn pem(body_separator: &str) -> String {
    format!(
        "-----BEGIN {k}-----{s}MIIEowIBAAKCAQEAsecretbody{s}moresecretbody{s}-----END {k}-----",
        k = "RSA PRIVATE KEY",
        s = body_separator,
    )
}

/// `C:\Users\<name>\...` without the literal in this file.
fn windows_home(name: &str, rest: &str) -> String {
    format!(r"C:\{}\{name}\{rest}", "Users")
}

/// Whatever `found_in` flags, `redact` must leave nothing it would flag again.
fn assert_fully_redacted(text: &str) -> String {
    assert!(found_in(text).is_some(), "not found at all: {text:?}");
    let out = redact(text).into_owned();
    assert_eq!(
        found_in(&out),
        None,
        "redaction left something sensitive: {text:?} -> {out:?}"
    );
    out
}

#[test]
fn a_private_key_block_across_lines_is_redacted_whole() {
    let text = format!("loaded {}\nand went on", pem("\n"));
    assert_eq!(found_in(&text), Some(Sensitive::Secret));

    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("loaded {REDACTED}\nand went on"));
}

#[test]
fn a_private_key_block_on_one_line_is_redacted_whole() {
    let text = format!("key {} end", pem(" "));
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("key {REDACTED} end"));
}

#[test]
fn a_private_key_block_with_no_end_is_redacted_to_the_end() {
    // A truncated key is still key material: everything after the header
    // goes, rather than guessing where the body stops.
    let text = format!(
        "key -----BEGIN {} PRIVATE KEY----- MIIEowIBAAKCAQEAsecretbody",
        "EC"
    );
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("key {REDACTED}"));
    assert!(!out.contains("secretbody"), "{out}");
}

#[test]
fn a_header_glued_to_its_neighbour_takes_the_neighbour_with_it() {
    // Whole-token, as for every other secret: `key=` says a key was there.
    let text = format!("key={}", pem("\n"));
    let out = assert_fully_redacted(&text);
    assert_eq!(out, REDACTED);
}

#[test]
fn a_certificate_alone_is_not_a_secret() {
    // The refusal that must stay a refusal: a public certificate is not key
    // material, and redacting one would hide what a log is for.
    let text = format!(
        "-----BEGIN {c}-----\nMIIB\n-----END {c}-----",
        c = "CERTIFICATE"
    );
    assert_eq!(found_in(&text), None);
    assert_eq!(redact(&text), text);
}

#[test]
fn a_drive_path_with_a_space_is_redacted_in_full() {
    let text = format!(r"opened {}:\Jane Doe\clients\acme\app.py now", "E");
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("opened {REDACTED} now"));
}

#[test]
fn a_windows_home_with_a_space_in_the_account_name_is_redacted_in_full() {
    let text = format!(
        "opened {} now",
        windows_home("First Last", r"project\app.py")
    );
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("opened {REDACTED} now"));

    let three = format!(
        "opened {} now",
        windows_home("Mary Ann Smith", r"project\app.py")
    );
    assert_eq!(
        assert_fully_redacted(&three),
        format!("opened {REDACTED} now")
    );
}

#[test]
fn a_unix_home_with_a_space_in_the_account_name_is_found_and_redacted() {
    for home in ["/home/", "/Users/"] {
        let text = format!("opened {home}first last/clients/acme/app.py now");
        assert_eq!(found_in(&text), Some(Sensitive::MachinePath), "{text}");
        let out = assert_fully_redacted(&text);
        assert_eq!(out, format!("opened {REDACTED} now"), "{text}");
    }
}

#[test]
fn every_spaced_directory_along_a_home_path_is_redacted() {
    let text = "opened /home/Jane Doe/My Projects/app.py now";
    let out = assert_fully_redacted(text);
    assert_eq!(out, format!("opened {REDACTED} now"));
}

#[test]
fn a_route_after_a_machine_path_survives() {
    // A word that starts with a separator begins a path of its own — a route
    // in the product's ordinary output — and is not part of the one before.
    let text = format!("{} matched GET /api/orders", windows_home("dev", "app.py"));
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("{REDACTED} matched GET /api/orders"));
}

#[test]
fn a_path_does_not_swallow_the_rest_of_a_sentence() {
    // A path reaches across at most three words to a later one that holds a
    // separator; the sentence here never offers one within reach.
    let text = format!(
        "opened {} and then wrote the report to out/report.md",
        windows_home("dev", "app.py")
    );
    let out = assert_fully_redacted(&text);
    assert_eq!(
        out,
        format!("opened {REDACTED} and then wrote the report to out/report.md")
    );
}

#[test]
fn a_home_directory_mentioned_in_prose_is_not_a_path() {
    // `/home/` followed by words and, eventually, an unrelated slash is not an
    // account name: the words do not lead straight to a separator.
    for safe in [
        "GET /api/orders",
        "the /home page links to api/routes.py",
        "/home/ and /Users/ are home roots",
    ] {
        assert_eq!(found_in(safe), None, "false positive on {safe}");
        assert_eq!(redact(safe), safe);
    }
}

#[test]
fn a_machine_path_and_a_key_in_one_text_are_both_redacted() {
    let text = format!(
        "{} held {}",
        windows_home("First Last", r"keys\id_rsa"),
        pem("\n")
    );
    assert_eq!(found_in(&text), Some(Sensitive::MachinePath));
    let out = assert_fully_redacted(&text);
    assert_eq!(out, format!("{REDACTED} held {REDACTED}"));
}

#[test]
fn route_evidence_under_home_or_users_is_not_a_path() {
    // Review of #217: evidence is what a bundle refuses on, and it is a
    // method and a path, or that pair twice. A route under `/home` or
    // `/Users` is not an account directory, and the spaced-name test must not
    // reach past it into the next pair.
    for safe in [
        "GET /home/dashboard",
        "POST /home/{id}/settings",
        "GET /Users/{id}/orders",
        "GET /home/feed -> GET /home/feed",
        "fetch(\"/home/dashboard\") at web/home.ts",
    ] {
        assert_eq!(found_in(safe), None, "false positive on {safe}");
        assert_eq!(redact(safe), safe);
    }
}
