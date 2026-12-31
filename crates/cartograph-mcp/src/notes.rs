//! What an answer cannot show although every file it covers was read.
//!
//! [`crate::parsing`] reports what could not be read. This reports the rest of
//! what an agent would otherwise take for a finding: source in a language the
//! analyser does not read (#303), a tree in which no back end was found
//! (#304), and a list of dependents that is empty (#299). An answer none of
//! them applies to carries no `notes`.

use cartograph_pipeline::absence::NO_BACKEND_ROUTES;
use cartograph_pipeline::pipeline::Analysis;
use cartograph_pipeline::table_names::{NamedBy, describe, one_to_ask};
use cartograph_pipeline::unproved::Unproved;

/// Said beside an empty list of dependents, with how many requests were
/// `refused` that are not known to fit it.
pub(crate) fn no_dependent(refused: Option<&str>) -> String {
    let refused = refused.map_or_else(String::new, |refused| format!(" {refused}."));
    format!(
        "No dependent was found. That does not prove there is none: a use written in a form \
         Cartograph does not read leaves no relationship and no refusal.{refused}"
    )
}

/// Said beside refused requests in the files where a trace ended.
pub(crate) const REFUSED_BESIDE: &str = "`refused` lists requests in the files where the walk \
     ended that were seen but not proved to reach a route, so the walk may not be complete. They \
     are not necessarily made by the symbols it ended at.";

/// Said beside dependents when refused requests may add to them.
pub(crate) fn may_be_reached(refused: usize) -> String {
    format!(
        "{refused} request{} seen and refused, and may reach this or one of its dependents: see \
         `refused`. Do not take it for unused.",
        if refused == 1 { " was" } else { "s were" }
    )
}

/// Said when something in the answer rests on a default (#328).
pub(crate) const RESTS_ON_DEFAULT: &str = "What has `prefix_defaults` or `rests_on_default` holds \
     only while a deployment keeps a default that the code states for the prefix of a route. \
     Neither the environment nor an env file was read, so whether it does is not known.";

/// The same for a map, which only counts relationships.
pub(crate) fn counted_on_a_default(edges: usize) -> Option<String> {
    let (rest, hold) = if edges == 1 {
        ("relationship rests", "it holds")
    } else {
        ("relationships rest", "they hold")
    };
    (edges > 0).then(|| {
        format!(
            "{edges} {rest} on a default that the code states for the prefix of a route: {hold} \
             only while a deployment keeps it. `trace` says which."
        )
    })
}

/// Said when several models name the table a blast is about, or one that was
/// refused (#327).
pub(crate) fn named_by(table: &str, models: &[NamedBy]) -> String {
    let mut said = describe(table, models);
    // The name of a refused model is not in the graph.
    if one_to_ask(models).is_some() {
        said.push_str(" To ask about one of them, ask `blast` about its model.");
    }
    said
}

/// Why a diff's removed relationships may still be there, one note a reason.
pub(crate) fn unproved(unproved: &[Unproved]) -> Vec<String> {
    let mut details: Vec<&str> = unproved.iter().map(|why| why.detail.as_str()).collect();
    details.sort_unstable();
    details.dedup();
    let shown = 5;
    let mut notes: Vec<String> = details
        .iter()
        .take(shown)
        .map(|detail| format!("No longer proved, and not necessarily removed: {detail}."))
        .collect();
    if details.len() > shown {
        notes.push(format!("And {} more reasons.", details.len() - shown));
    }
    notes
}

/// The notes on any answer over this tree.
pub(crate) fn notes(analysis: &Analysis) -> Vec<String> {
    let unsupported = analysis
        .unsupported
        .describe()
        .map(|files| format!("Not read: {files}. What they use is missing from this answer."));
    let no_routes = analysis
        .no_backend_routes()
        .then(|| NO_BACKEND_ROUTES.to_owned());
    let routers = analysis.unread_routers.describe();
    let routers = routers.map(|line| format!("Not read: {line}."));
    let found = unsupported.into_iter().chain(no_routes);
    found.chain(routers).collect()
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
