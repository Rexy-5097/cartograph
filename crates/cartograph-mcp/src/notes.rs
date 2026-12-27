//! What an answer cannot show although every file it covers was read.
//!
//! [`crate::parsing`] reports what could not be read. This reports the rest of
//! what an agent would otherwise take for a finding: source in a language the
//! analyser does not read (#303), a tree in which no back end was found
//! (#304), and a list of dependents that is empty (#299). An answer none of
//! them applies to carries no `notes`.

use cartograph_pipeline::absence::NO_BACKEND_ROUTES;
use cartograph_pipeline::pipeline::Analysis;

/// Said beside an empty list of dependents.
pub(crate) const NO_DEPENDENT: &str = "No dependent was found. That does not prove there is \
     none: a use written in a form Cartograph does not read leaves no relationship and no \
     refusal.";

/// The notes on any answer over this tree.
pub(crate) fn notes(analysis: &Analysis) -> Vec<String> {
    let unsupported = analysis
        .unsupported
        .describe()
        .map(|files| format!("Not read: {files}. What they use is missing from this answer."));
    let no_routes = analysis
        .no_backend_routes()
        .then(|| NO_BACKEND_ROUTES.to_owned());
    unsupported.into_iter().chain(no_routes).collect()
}

/// The same notes for an error, which is text alone. Starts with a full stop
/// when there are any, as [`crate::parsing::error_note`] does.
pub(crate) fn error_note(analysis: &Analysis) -> String {
    notes(analysis)
        .iter()
        .fold(String::new(), |mut text, note| {
            text.push_str(". ");
            text.push_str(note.trim_end_matches('.'));
            text
        })
}
