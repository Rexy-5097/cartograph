//! Real-repository corpora, which ignored tests name through the environment.
//!
//! A test that needs a pinned checkout is `#[ignore]`d, because the checkout is
//! not vendored, so its body runs only when someone asks for it with
//! `--ignored`. If it then returned early because the variable was missing, the
//! run would report it `ok` having checked nothing, and a reader could not tell
//! that pass from a real one. A test that did not run must not pass.

use std::env::VarError;

/// The value of `name`, the variable an ignored test reads its corpus from.
///
/// # Panics
///
/// Panics, naming `name`, if the variable is unset or is not valid Unicode, so
/// the test fails instead of passing without running. The message never
/// contains the variable's value.
#[must_use]
pub fn required_env(name: &str) -> String {
    match std::env::var(name) {
        Ok(value) => value,
        Err(VarError::NotPresent) => panic!(
            "{name} is not set, so this test did not run: it needs a real checkout \
             that is not vendored. Set {name} to its path and run it again."
        ),
        Err(VarError::NotUnicode(_)) => panic!(
            "{name} is not valid Unicode, so this test did not run. \
             Set {name} to the checkout's path and run it again."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name no environment sets.
    const UNSET: &str = "CARTOGRAPH_TESTKIT_NEVER_SET";

    /// What a test that called [`required_env`] reports when it fails.
    fn failure(name: &str) -> String {
        let payload = std::panic::catch_unwind(|| required_env(name))
            .expect_err("a missing corpus must fail the test, not let it pass");
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default()
    }

    #[test]
    fn a_missing_corpus_fails_the_test_and_names_the_variable() {
        assert!(
            std::env::var_os(UNSET).is_none(),
            "precondition: {UNSET} is unset"
        );
        let message = failure(UNSET);
        assert!(
            message.starts_with("CARTOGRAPH_TESTKIT_NEVER_SET is not set"),
            "the message must lead with the variable to set: {message}"
        );
        assert!(
            message.contains("did not run"),
            "the message must say nothing was checked: {message}"
        );
    }

    #[test]
    fn a_set_variable_is_returned_unchanged() {
        // Every process cargo starts has PATH.
        assert_eq!(
            required_env("PATH"),
            std::env::var("PATH").expect("PATH is set")
        );
    }
}
