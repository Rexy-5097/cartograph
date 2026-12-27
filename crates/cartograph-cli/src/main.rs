//! The `cartograph` command-line interface.
//!
//! One of three planned clients of the same core graph API — the desktop
//! application and the MCP server are the others. The CLI holds no analysis
//! logic of its own: every command composes library calls, and `pipeline`
//! runs the same sequence for all of them so two commands cannot report on
//! differently-built graphs.
//!
//! # The command surface at M09
//!
//! `cartograph <path>` — analyse a repository and summarise what was found.
//! `cartograph symbols` — list the names the graph holds.
//! `cartograph trace <symbol>` — follow one relationship across the stack.
//! `cartograph parse` — extracted syntactic facts and diagnostics.
//! `cartograph normalize` — each observation's raw form beside its canonical one.
//! `cartograph match` — every match decision, including the refusals.
//! `cartograph version` — release identity.
//!
//! The surface is deliberately small. A command that exists but does not work
//! is a documentation defect, so nothing is present as a stub.
//!
//! # Output discipline
//!
//! stdout carries the command's result and nothing else; diagnostics, progress
//! and logs go to stderr. Under `--json`, stdout is a single JSON document —
//! on success *and* on failure, so a consumer never has to decide whether to
//! parse. Colour is not used at all: plain text is what stays readable in a
//! pipe, a log file and a screen reader alike.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

mod blast_cmd;
mod diff_cmd;
mod json;
mod match_cmd;
mod normalize_cmd;
mod output;
mod parse_cmd;
mod summary_cmd;
mod symbols_cmd;
mod trace_cmd;
mod version;

// Analysis is composed once, in `cartograph-pipeline`, and every client uses
// that sequence rather than its own. Re-exported at the crate root so the
// command modules keep addressing them as `crate::pipeline` and friends: the
// move changed where the code lives, not what the CLI does with it.
pub(crate) use cartograph_pipeline::{discovery, error, pipeline, unread};

use error::{CliError, ExitCode};
use unread::Unread;

/// Compute the architecture. Prove the relationships.
#[derive(Debug, Parser)]
#[command(
    name = "cartograph",
    version,
    about,
    long_about = None,
    args_conflicts_with_subcommands = true,
    after_help = "\
Run `cartograph .` to analyse the current repository.

Exit codes:
  0  success            2  usage error       3  path or input error
  4  analysis error     5  symbol not found  6  ambiguous symbol
  7  partial analysis (only with --strict)"
)]
struct Cli {
    /// Repository to analyse. Use `.` for the current directory.
    ///
    /// Given on its own this runs the default summary.
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,

    /// Emit a JSON document instead of a human summary.
    ///
    /// stdout carries the JSON and nothing else, including when the command
    /// fails: an error is reported as a JSON document too. Every document
    /// carries `schema_version` and `command`, except `version`, which
    /// describes the binary rather than an analysis.
    #[arg(long, global = true)]
    json: bool,

    /// Exit non-zero when some files could not be parsed, a directory below
    /// the path could not be listed, or a source file or directory name is
    /// not valid UTF-8.
    ///
    /// Off by default: real repositories contain files no parser handles, and
    /// a partial analysis is a normal, reported outcome rather than a failure.
    #[arg(long, global = true)]
    strict: bool,

    /// Increase log verbosity. Repeat for more detail (-v, -vv).
    ///
    /// Overridden by the `CARTOGRAPH_LOG` environment variable when set.
    #[arg(short, long, action = clap::ArgAction::Count, global = true)]
    verbose: u8,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// List the symbols in the graph: the names `trace` and `blast` accept.
    ///
    /// Grouped by kind, with each one's location. A name several symbols
    /// share is written in the qualified form that selects just one of them.
    /// A symbol no relationship touches is not in the graph, and not listed.
    Symbols {
        /// Repository to analyse.
        #[arg(default_value = ".", value_name = "PATH")]
        path: PathBuf,
        /// List one kind only.
        #[arg(
            long,
            value_name = "KIND",
            value_parser = clap::builder::PossibleValuesParser::new(
                cartograph_core::identity::NODE_KINDS.map(cartograph_core::identity::kind_token),
            ),
        )]
        kind: Option<String>,
        /// Leave out every relationship whose source is in a test path.
        ///
        /// Test paths are recognised by name alone (the rule `path-test/1`),
        /// so a test named otherwise is still counted. The output says how
        /// many relationships were left out.
        #[arg(long)]
        exclude_tests: bool,
    },
    /// Follow one symbol's relationships across the stack.
    ///
    /// Walks the graph outward from the named symbol, reporting each hop with
    /// its confidence, provenance, evidence and location. Where the chain
    /// stops, it says so rather than implying the path is complete.
    Trace {
        /// The symbol to trace. Qualify as `file:name`, or `kind:name` for one
        /// with no file (`table:Customer`), to disambiguate.
        #[arg(value_name = "SYMBOL")]
        symbol: String,
        /// Repository to analyse.
        #[arg(long, default_value = ".", value_name = "PATH")]
        path: PathBuf,
        /// How many hops to follow before stopping. At most 500.
        #[arg(
            long,
            default_value_t = trace_cmd::DEFAULT_MAX_DEPTH,
            value_name = "N",
            value_parser = clap::builder::RangedU64ValueParser::<usize>::new()
                .range(0..=trace_cmd::MAX_DEPTH_LIMIT as u64),
        )]
        max_depth: usize,
        /// How many paths to report before stopping.
        ///
        /// A path is one route from the symbol to where the walk stopped. A
        /// node reached by two routes is shown on both, so a densely
        /// connected call graph has far more paths than nodes. When the limit
        /// cuts the walk, the output says so.
        #[arg(
            long,
            default_value_t = trace_cmd::DEFAULT_MAX_PATHS,
            value_name = "N",
            value_parser = at_least_one_path,
        )]
        max_paths: usize,
        /// Leave out every relationship whose source is in a test path.
        ///
        /// Test paths are recognised by name alone (the rule `path-test/1`),
        /// so a test named otherwise is still counted. The output says how
        /// many relationships were left out.
        #[arg(long)]
        exclude_tests: bool,
    },
    /// Report what depends on a symbol, across language boundaries.
    ///
    /// Walks the graph *inward* to the named symbol: everything that can reach
    /// it through a dependency relationship, with the confidence of the
    /// best-supported route and one representative route per artefact. The
    /// inverse of `trace`, which walks outward.
    Blast {
        /// The symbol to query. Qualify as `file:name`, or `kind:name` for one
        /// with no file (`table:Customer`), to disambiguate.
        #[arg(value_name = "SYMBOL")]
        symbol: String,
        /// Repository to analyse.
        #[arg(long, default_value = ".", value_name = "PATH")]
        path: PathBuf,
        /// Leave out every relationship whose source is in a test path.
        ///
        /// Test paths are recognised by name alone (the rule `path-test/1`),
        /// so a test named otherwise is still counted. The output says how
        /// many relationships were left out.
        #[arg(long)]
        exclude_tests: bool,
    },
    /// Compare two checked-out trees and report what changed architecturally.
    ///
    /// Takes two directories rather than two revisions: Cartograph has no git
    /// dependency, so the caller decides how the trees came to exist -- `git
    /// worktree add` is the usual answer. Correspondence between the analyses
    /// is by stable `(kind, name, file)` identity, never by node id, so a
    /// relationship that merely moved down its file is not reported as churn.
    Diff {
        /// The earlier tree.
        #[arg(value_name = "BEFORE")]
        before: PathBuf,
        /// The later tree.
        #[arg(value_name = "AFTER")]
        after: PathBuf,
        /// Render the architecture review as Markdown, for a pull request
        /// comment. M14's Action runs the binary and posts what it returns,
        /// so the review is produced here rather than assembled in YAML.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Leave out every relationship whose source is in a test path, in
        /// both trees, so the comparison is between like and like.
        ///
        /// Test paths are recognised by name alone (the rule `path-test/1`),
        /// so a test named otherwise is still counted. The output says how
        /// many relationships each tree left out.
        #[arg(long)]
        exclude_tests: bool,
    },
    /// Extract syntactic facts from TypeScript, TSX and Python source.
    ///
    /// Reports what the files say — symbols, imports, call sites, string and
    /// template structure, HTTP-looking call shapes — plus parse diagnostics.
    /// Facts are observations; nothing here is a resolved relationship.
    Parse {
        /// A source file, or a directory to walk.
        path: PathBuf,
    },
    /// Canonicalise the route and HTTP-call observations under a path.
    ///
    /// Shows each observation's raw form beside its canonical form. Client
    /// calls are not matched against route declarations.
    Normalize {
        /// A source file, or a directory to walk.
        path: PathBuf,
    },
    /// Match client HTTP calls against backend routes.
    ///
    /// Reports each decision with its candidates, confidence and evidence.
    /// Ambiguous results produce no edge and say so.
    Match {
        /// A file, or a directory to walk.
        path: PathBuf,
        /// Leave out every client call observed in a test path, with its
        /// decision, and every relationship whose source is in one.
        ///
        /// Test paths are recognised by name alone (the rule `path-test/1`),
        /// so a test named otherwise is still counted. The totals say how
        /// many were left out.
        #[arg(long)]
        exclude_tests: bool,
    },
    /// Print version and build information.
    Version,
}

impl Command {
    /// The name used in `--json` documents and error envelopes.
    fn name(&self) -> &'static str {
        match self {
            Self::Symbols { .. } => symbols_cmd::COMMAND,
            Self::Trace { .. } => "trace",
            Self::Blast { .. } => "blast",
            Self::Diff { .. } => "diff",
            Self::Parse { .. } => "parse",
            Self::Normalize { .. } => "normalize",
            Self::Match { .. } => "match",
            Self::Version => "version",
        }
    }
}

fn main() -> std::process::ExitCode {
    let cli = Cli::parse();
    if let Some(error) = misplaced_subcommand(&cli, std::env::args_os()) {
        error.exit();
    }
    init_tracing(cli.verbose);

    let command_name = cli.command.as_ref().map_or("summary", Command::name);

    let outcome = dispatch(&cli);

    let code = match outcome {
        Ok((text, code)) => {
            let written = output::emit(&text);
            // A write failure outranks a successful analysis: the caller did
            // not receive the result, so reporting success would be false.
            if written == ExitCode::Success {
                code
            } else {
                written
            }
        }
        Err(error) => report_failure(&error, command_name, cli.json),
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    std::process::ExitCode::from(code.code() as u8)
}

/// The usage error for a subcommand name the parser took for `[PATH]`.
///
/// Once an option is seen, the parser fills `[PATH]` with the next word, and
/// says so only when a further word is left over. `cartograph --json version`
/// has none, so it asked to analyse a directory called `version` (#269). A
/// directory of that name is still reached as `./version`, or after `--`.
fn misplaced_subcommand(
    cli: &Cli,
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> Option<clap::Error> {
    use clap::CommandFactory;

    if cli.command.is_some() {
        return None;
    }
    // As typed: a `PathBuf` compares `version/` equal to `version`.
    let path = cli.path.as_ref()?.as_os_str();
    args.into_iter()
        .skip(1)
        .take_while(|arg| arg != "--")
        .find(|arg| arg == path)?;

    let mut command = Cli::command();
    // `help` is not in the list until the command is built.
    command.build();
    let name = command.find_subcommand(path)?.get_name().to_owned();
    Some(command.error(
        clap::error::ErrorKind::ArgumentConflict,
        format!(
            "the subcommand '{name}' must come before any option\n\n  tip: to analyse a \
             directory of that name, write './{name}'"
        ),
    ))
}

/// Whether test code stays in the analysis: `--exclude-tests` (#164).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tests {
    /// Everything that was read, as every command reports by default.
    Included,
    /// Without what test paths assert; see `cartograph_pipeline::exclude_tests`.
    Excluded,
}

impl Tests {
    const fn from_flag(exclude: bool) -> Self {
        if exclude {
            Self::Excluded
        } else {
            Self::Included
        }
    }

    /// Runs the pipeline this choice asks for. The one place a command
    /// chooses, so no command can filter differently from another.
    pub(crate) fn analyse(
        self,
        path: &std::path::Path,
        options: pipeline::Options,
    ) -> Result<pipeline::Analysis, CliError> {
        match self {
            Self::Included => pipeline::run(path, options),
            Self::Excluded => pipeline::run_excluding_tests(path, options),
        }
    }
}

/// Keep successful partial results available even when CI asks for exit 7.
///
/// Whatever was found and not read counts: a file that could not be parsed, a
/// directory that could not be listed (#198), source under a name that is not
/// valid UTF-8 (#271). What it holds is missing from the result, so a
/// `no-match` there is not a finding, and `--strict` must not pass it.
fn partial_error(strict: bool, unread: &Unread) -> Option<CliError> {
    if !strict || unread.is_empty() {
        return None;
    }
    let mut reasons = Vec::new();
    if !unread.files.is_empty() {
        reasons.push(format!(
            "{} file(s) could not be parsed",
            unread.files.len()
        ));
    }
    if !unread.unlistable.is_empty() {
        reasons.push(unread::count_unlistable(unread.unlistable.len()));
    }
    if !unread.non_utf8.is_empty() {
        reasons.push(unread::count_non_utf8(unread.non_utf8.len()));
    }
    let message = format!(
        "{}, and --strict treats that as a failure",
        reasons.join(" and ")
    );
    let hint = if !unread.non_utf8.is_empty() {
        "the warnings on stderr name each path; rename it or grant read access to it, or drop \
         --strict"
    } else if !unread.unlistable.is_empty() {
        "the warnings on stderr name each directory; grant read access to them, or drop --strict"
    } else {
        "run `cartograph parse` on the repository to see which files, or drop --strict"
    };
    Some(CliError::new(error::ErrorCode::PartialAnalysis, message).with_hint(hint))
}

fn analysis_exit(complaint: Option<&CliError>, json: bool) -> ExitCode {
    if let Some(error) = complaint {
        if !json {
            output::emit_error(&error.to_string());
        }
        ExitCode::Partial
    } else {
        ExitCode::Success
    }
}

/// Runs the requested command, returning what to print and how to exit.
fn dispatch(cli: &Cli) -> Result<(String, ExitCode), CliError> {
    match &cli.command {
        Some(Command::Symbols {
            path,
            kind,
            exclude_tests,
        }) => symbols_cmd::run(
            path,
            kind.as_deref()
                .and_then(cartograph_core::identity::kind_from_token),
            cli.json,
            cli.strict,
            Tests::from_flag(*exclude_tests),
        ),
        Some(Command::Trace {
            symbol,
            path,
            max_depth,
            max_paths,
            exclude_tests,
        }) => trace_cmd::run(
            path,
            symbol,
            *max_depth,
            *max_paths,
            cli.json,
            cli.strict,
            Tests::from_flag(*exclude_tests),
        ),
        Some(Command::Blast {
            symbol,
            path,
            exclude_tests,
        }) => blast_cmd::run(
            path,
            symbol,
            cli.json,
            cli.strict,
            Tests::from_flag(*exclude_tests),
        ),
        Some(Command::Diff {
            before,
            after,
            markdown,
            exclude_tests,
        }) => {
            // `--json` and `--markdown` are mutually exclusive at the parser,
            // so the order of these arms cannot hide one behind the other.
            let form = if *markdown {
                diff_cmd::Form::Markdown
            } else if cli.json {
                diff_cmd::Form::Json
            } else {
                diff_cmd::Form::Text
            };
            diff_cmd::run(
                before,
                after,
                form,
                cli.strict,
                Tests::from_flag(*exclude_tests),
            )
        }
        Some(Command::Parse { path }) => parse_cmd::run(path, cli.json, cli.strict),
        Some(Command::Normalize { path }) => normalize_cmd::run(path, cli.json, cli.strict),
        Some(Command::Match {
            path,
            exclude_tests,
        }) => match_cmd::run(path, cli.json, cli.strict, Tests::from_flag(*exclude_tests)),
        Some(Command::Version) => version::run(cli.json).map(|text| (text, ExitCode::Success)),
        // Nothing to do and nothing named: show how to use the tool. That is
        // a usage error, not a silent success, so it exits 2.
        None => {
            let Some(path) = &cli.path else {
                use clap::CommandFactory;
                // Help on stderr, not stdout: this is the "you have not told
                // me what to do" path, and it exits non-zero. stdout is
                // reserved for a command's result, so a pipe gets nothing.
                output::emit_error(&Cli::command().render_help().to_string());
                std::process::exit(ExitCode::Usage.code());
            };
            summary_cmd::run(path, cli.json, cli.strict)
        }
    }
}

/// Renders a failure and returns the exit status it produces.
///
/// In JSON mode the error becomes a JSON document on stdout, so a consumer
/// parsing `--json` output always receives JSON. In text mode it goes to
/// stderr, leaving stdout empty.
fn report_failure(error: &CliError, command: &'static str, as_json: bool) -> ExitCode {
    if as_json {
        let envelope = json::ErrorEnvelope::new(command, error);
        match serde_json::to_string_pretty(&envelope) {
            Ok(mut text) => {
                text.push('\n');
                output::emit(&text);
            }
            // Serialising a fixed-shape error document cannot realistically
            // fail, but falling back to the human form beats printing nothing.
            Err(_) => output::emit_error(&error.to_string()),
        }
    } else {
        output::emit_error(&error.to_string());
    }
    error.exit()
}

/// Configures logging.
///
/// Logs carry spans and structured fields, never source-file contents,
/// environment variable values or credentials (RULE 015). That is enforced by
/// the field formatter rather than promised: every value passes through
/// `cartograph_pipeline::redaction`, so a call site that logs something it
/// should not is redacted rather than trusted.
fn init_tracing(verbosity: u8) {
    let default = match verbosity {
        0 => "warn",
        1 => "info",
        2 => "debug",
        _ => "trace",
    };

    // CARTOGRAPH_LOG rather than RUST_LOG: a developer analysing a Rust
    // project should be able to set RUST_LOG for their own program without
    // Cartograph's logging changing underneath them.
    let filter = tracing_subscriber::EnvFilter::try_from_env("CARTOGRAPH_LOG")
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new(default));

    // The redacting field formatter, not the default one. RULE 015 is a
    // property of the sink rather than of whoever wrote the call site, and
    // this is where that becomes true (ADR-0021, M16 Slice 3).
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        // Colour only for a terminal. A warning shows at the default level
        // (an unlistable directory, #198), and a script reading stderr should
        // get its words, not escape codes.
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .fmt_fields(cartograph_pipeline::redaction::Redacting)
        .init();
}

/// Parses `--max-paths`: a whole number, at least `1`.
///
/// A ranged parser would say `0 is not in 1..18446744073709551615`, which is
/// true and unhelpful; this says what the flag needs. Still a usage error,
/// exit `2`, before anything is analysed.
fn at_least_one_path(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(0) => Err("a trace reports at least 1 path".to_owned()),
        Ok(paths) => Ok(paths),
        Err(_) => Err("expected a whole number of paths, at least 1".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn the_command_tree_is_well_formed() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_command_surface_is_the_accepted_surface() {
        // The command set is a deliberate milestone decision, and this test
        // exists so widening it cannot happen by accident. `trace`, `parse`,
        // `normalize`, `match`, `version` and the default summary are M09's;
        // `blast` is M12's and `diff` is M13's, each added when the milestone
        // that owns it was built. `symbols` is #305: `trace` and `blast` need
        // a name, and nothing else printed them. If this test fails, the scope
        // moved -- decide whether it should have, then change this list on
        // purpose.
        let command = Cli::command();
        let names: Vec<_> = command
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        assert_eq!(
            names,
            vec![
                "symbols",
                "trace",
                "blast",
                "diff",
                "parse",
                "normalize",
                "match",
                "version"
            ]
        );
    }

    #[test]
    fn no_unbuilt_milestone_command_is_present() {
        // Named explicitly so an accidental addition fails loudly rather than
        // shipping a capability the project has not built. `diff` has left the
        // list: M13 built it. The rest are still unbuilt milestones.
        let command = Cli::command();
        let names: Vec<_> = command
            .get_subcommands()
            .map(clap::Command::get_name)
            .collect();
        for forbidden in ["watch", "serve", "ask", "mcp", "ui", "desktop"] {
            assert!(
                !names.contains(&forbidden),
                "`{forbidden}` is a later milestone's deliverable"
            );
        }
    }

    #[test]
    fn a_bare_path_is_the_default_summary() {
        let cli = Cli::try_parse_from(["cartograph", "."]).expect("parses");
        assert!(cli.command.is_none());
        assert_eq!(cli.path, Some(PathBuf::from(".")));
    }

    #[test]
    fn json_is_global_and_may_follow_the_subcommand() {
        let cli = Cli::try_parse_from(["cartograph", "match", ".", "--json"]).expect("parses");
        assert!(cli.json);
        assert!(matches!(cli.command, Some(Command::Match { .. })));
    }

    #[test]
    fn json_is_global_and_may_precede_the_path() {
        let cli = Cli::try_parse_from(["cartograph", "--json", "."]).expect("parses");
        assert!(cli.json);
        assert_eq!(cli.path, Some(PathBuf::from(".")));
    }

    fn misplaced(args: &[&str]) -> Option<clap::Error> {
        let args: Vec<_> = std::iter::once(&"cartograph")
            .chain(args)
            .map(std::ffi::OsString::from)
            .collect();
        let cli = Cli::try_parse_from(&args).expect("the parser itself accepts it");
        misplaced_subcommand(&cli, args)
    }

    /// Issue #269, for every subcommand the parser has and every global
    /// option, so one added later is covered.
    #[test]
    fn a_subcommand_name_after_an_option_is_not_a_path() {
        let mut command = Cli::command();
        command.build();
        let names: Vec<String> = command
            .get_subcommands()
            .map(|c| c.get_name().to_owned())
            .collect();
        assert!(names.iter().any(|n| n == "help"), "{names:?}");
        for name in &names {
            for options in [
                &["--json"][..],
                &["--strict"],
                &["-v"],
                &["-vv"],
                &["--verbose"],
                &["--json", "--strict"],
            ] {
                let args: Vec<&str> = options.iter().copied().chain([name.as_str()]).collect();
                let error = misplaced(&args).unwrap_or_else(|| panic!("{args:?} is accepted"));
                assert_eq!(error.exit_code(), 2, "{args:?}");
                assert!(error.use_stderr(), "{args:?}");
                assert!(error.to_string().contains(name), "{error}");
            }
        }
        // An option after it as well.
        assert!(misplaced(&["--json", "version", "--strict"]).is_some());
    }

    #[test]
    fn a_path_that_only_resembles_a_subcommand_is_a_path() {
        for args in [
            &["--json", "./version"][..],
            &["--json", "version/"],
            &["--json", "src/version"],
            &["--json", "Version"],
            &["--json", "versions"],
            // What follows `--` is an argument whatever it says.
            &["--json", "--", "version"],
            &["--", "version"],
            &["--json", "."],
            &["."],
            &["--json"],
            // The subcommand itself.
            &["version"],
            &["version", "--json"],
            &["trace", "version", "--json"],
        ] {
            assert!(misplaced(args).is_none(), "{args:?}");
        }
    }

    /// Two reasons keep the wording they had; a third joins them.
    #[test]
    fn the_strict_error_counts_every_kind_of_unread_path() {
        let one = |path: &str| vec![path.to_owned()];
        let mut unread = Unread::default();
        assert!(partial_error(true, &unread).is_none());
        unread.non_utf8 = one("caf\u{FFFD}");
        assert!(partial_error(false, &unread).is_none(), "off by default");
        assert_eq!(
            partial_error(true, &unread).expect("partial").message,
            "1 file or directory name is not valid UTF-8, and --strict treats that as a failure"
        );
        unread.files = one("a.py");
        unread.unlistable = one("data");
        assert_eq!(
            partial_error(true, &unread).expect("partial").message,
            "1 file(s) could not be parsed and 1 directory could not be listed and 1 file or \
             directory name is not valid UTF-8, and --strict treats that as a failure"
        );
    }

    #[test]
    fn trace_defaults_to_the_current_directory() {
        let cli = Cli::try_parse_from(["cartograph", "trace", "CheckoutButton"]).expect("parses");
        match cli.command {
            Some(Command::Trace {
                symbol,
                path,
                max_depth,
                exclude_tests,
                ..
            }) => {
                assert_eq!(symbol, "CheckoutButton");
                assert_eq!(path, PathBuf::from("."));
                assert_eq!(max_depth, trace_cmd::DEFAULT_MAX_DEPTH);
                assert!(!exclude_tests, "test code is included unless asked");
            }
            other => panic!("expected trace, got {other:?}"),
        }
    }

    #[test]
    fn strict_is_off_unless_asked_for() {
        let cli = Cli::try_parse_from(["cartograph", "."]).expect("parses");
        assert!(!cli.strict);
        let strict = Cli::try_parse_from(["cartograph", ".", "--strict"]).expect("parses");
        assert!(strict.strict);
    }

    #[test]
    fn command_names_match_the_json_command_field() {
        let cli = Cli::try_parse_from(["cartograph", "trace", "X"]).expect("parses");
        assert_eq!(cli.command.as_ref().map(Command::name), Some("trace"));
    }
}
