//! Requests described to a function that is not known to send them (#300).
//!
//! `useTable({ url: '/api/orders' })` may load the table from that URL, or
//! only link to it. The extractor marks such a call when neither what the
//! callee is bound to nor what it is called decides it
//! ([`RequestContext::SenderUnknown`]). The callee's own code can: it sends
//! the request when
//!
//! - it is an axios instance another module creates, or passes the object to
//!   one, or to axios ([`AxiosBases`] follows it); or
//! - it is a function of this project that makes a request to the `url`, or
//!   `endpoint`, it was given, or hands it on to one that does
//!   ([`HandedOn`](cartograph_parser::model::HandedOn)).
//!
//! Every other such call stays unknown, and is refused as `SenderUnknown`: it
//! may be a request, and nothing read here says that it is.

use std::collections::{HashMap, HashSet};

use cartograph_parser::model::{
    CallSite, FileAnalysis, HttpCallObservation, RequestContext, Span, SymbolKind,
};

use crate::client_trace::{Callees, FunctionId};
use crate::urlconf::contains;
use crate::{AxiosBases, ModuleIndex};

/// The calls given a request's description that nothing shows sending it.
#[derive(Debug, Default)]
pub struct Senders {
    unknown: HashMap<String, HashSet<Span>>,
}

impl Senders {
    /// Follows the callee of every call the extractor could not decide.
    #[must_use]
    pub fn build<'a>(
        files: &'a [FileAnalysis],
        modules: &ModuleIndex<'a>,
        axios: &AxiosBases<'a>,
    ) -> Self {
        let mut functions = Functions {
            files: files
                .iter()
                .map(|file| (file.path.as_str(), file))
                .collect(),
            callees: Callees::new(modules),
            calls: HashMap::new(),
            decided: HashMap::new(),
        };
        let mut unknown: HashMap<String, HashSet<Span>> = HashMap::new();
        for file in files {
            for call in &file.http_calls {
                if call.request_context == Some(RequestContext::SenderUnknown)
                    && !axios.sends(file, call)
                    && !functions.send(file, call.span)
                {
                    unknown
                        .entry(file.path.clone())
                        .or_default()
                        .insert(call.span);
                }
            }
        }
        Self { unknown }
    }

    /// Whether nothing shows that `call`, in the file at `path`, is sent.
    #[must_use]
    pub fn is_unknown(&self, path: &str, call: &HttpCallObservation) -> bool {
        self.unknown
            .get(path)
            .is_some_and(|calls| calls.contains(&call.span))
    }
}

/// How many functions one call is followed through.
const MAX_FUNCTIONS: usize = 32;

/// The project's functions, read for what they do with a URL they are given.
struct Functions<'i, 'a> {
    files: HashMap<&'a str, &'a FileAnalysis>,
    callees: Callees<'i, 'a>,
    /// Each file's calls by where they end, which no two share.
    calls: HashMap<&'a str, HashMap<(u32, u32), &'a CallSite>>,
    /// Whether each function followed sends what it is given.
    decided: HashMap<FunctionId, bool>,
}

impl<'a> Functions<'_, 'a> {
    /// Whether the call at `span` in `file` is of a function that sends the
    /// request described to it, itself or through others it hands it on to.
    fn send(&mut self, file: &'a FileAnalysis, span: Span) -> bool {
        let Some(first) = self.called(file, span) else {
            return false;
        };
        if let Some(decided) = self.decided.get(&first) {
            return *decided;
        }
        let mut seen = HashSet::from([first.clone()]);
        let mut pending = vec![first.clone()];
        let mut sends = false;
        while let Some(function) = pending.pop() {
            let Some((declaring, body)) = self.declaration(&function) else {
                continue;
            };
            for handed in &declaring.handed_on {
                if !contains(body, handed.span) {
                    continue;
                }
                if handed.sends {
                    sends = true;
                    break;
                }
                if let Some(next) = self.called(declaring, handed.span) {
                    if seen.len() < MAX_FUNCTIONS && seen.insert(next.clone()) {
                        pending.push(next);
                    }
                }
            }
            if sends {
                break;
            }
        }
        self.decided.insert(first, sends);
        sends
    }

    /// The function called where the call at `span` ends.
    fn called(&mut self, file: &'a FileAnalysis, span: Span) -> Option<FunctionId> {
        let calls = self.calls.entry(file.path.as_str()).or_insert_with(|| {
            let end = |call: &CallSite| (call.span.end_line, call.span.end_column);
            file.calls.iter().map(|call| (end(call), call)).collect()
        });
        let call = *calls.get(&(span.end_line, span.end_column))?;
        Some(self.callees.declared(file, call)?.id)
    }

    /// The file and the extent of a function declared once. Of two of a name,
    /// which one is called is not known.
    fn declaration(&self, (path, name): &FunctionId) -> Option<(&'a FileAnalysis, Span)> {
        let file = *self.files.get(path.as_str())?;
        let mut declared = file.symbols.iter().filter(|symbol| {
            &symbol.name == name
                && matches!(
                    symbol.kind,
                    SymbolKind::Function | SymbolKind::Method | SymbolKind::Variable
                )
        });
        match (declared.next(), declared.next()) {
            (Some(symbol), None) => Some((file, symbol.span)),
            _ => None,
        }
    }
}
