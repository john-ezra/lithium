//! The switches that would have Claude's adapter, or the Agent SDK inside it, write what it handles somewhere of its
//! own: a debug file, a log, a trace, a profile. The daemon starts every adapter without any of them, and hands
//! `claude` those that are its own.
//!
//! Read from the SDK this repository pins, 0.3.332, and to be read again whenever it is raised. In the SDK's
//! `sdk.mjs`: every upper-case name with a word of output in it (DEBUG, LOG, TRAC, TELEM, OTEL, DIAG, PROF, RECORD,
//! TEE, PERFETTO, DATADOG, METRIC, DUMP, VERBOSE, CAPTURE, INSPECT, REPORT, TRANSCRIPT, AUDIT, SPAN); the catalogue
//! of variables that holds `DEBUG_CLAUDE_AGENT_SDK`; the options `query()` destructures; and every write to a file
//! or to stderr, followed back to what turns it on. A name that only tunes output once it is on, such as an
//! interval or a length, switches nothing on and is left out.

use serde_json::{Map, Value};
use std::ffi::OsString;

/// Switches never given to the adapter or to `claude`: the SDK's own, or ones it never passes `claude` itself.
pub(super) const ADAPTERS: &[&str] = &[
    // The SDK's debug file, beside `claude`'s configuration; in `claude`'s environment, it has the SDK turn on
    // `claude`'s debug log too.
    "DEBUG_CLAUDE_AGENT_SDK",
    // The SDK's debug log.
    "DEBUG",
    // Node's flags, among them profiles and reports of what the process holds.
    "NODE_OPTIONS",
];

/// Switches kept from the adapter but given to `claude`, whose own they are too. One that ends in `*` stands for
/// every name that begins with what comes before it.
pub(super) const CLAUDES: &[&str] = &[
    "DEBUG_SDK",
    "CLAUDE_DEBUG",
    "CLAUDE_CODE_DEBUG_LOGS_DIR",
    "CLAUDE_CODE_DEBUG_LOG_LEVEL",
    "CLAUDE_CODE_DEBUG_REPAINTS",
    "CLAUDE_CODE_DIAGNOSTICS_FILE",
    "CLAUDE_CODE_SESSION_LOG",
    "CLAUDE_CODE_TEE_SDK_STDOUT",
    "CLAUDE_CODE_TERMINAL_RECORDING",
    "CLAUDE_PTY_RECORD",
    "CLAUDE_CODE_FRAME_TIMING_LOG",
    "CLAUDE_CODE_PERFETTO_TRACE",
    "CLAUDE_CODE_PROFILE_STARTUP",
    "CLAUDE_CODE_BENCH_LIVE_COUNTS",
    "CLAUDE_CODE_NORMALIZE_PREFIX_CACHE_VERIFY",
    "CLAUDE_CODE_ENABLE_TELEMETRY",
    "CLAUDE_CODE_ENHANCED_TELEMETRY_BETA",
    "ENABLE_ENHANCED_TELEMETRY_BETA",
    "ENABLE_BETA_TRACING_DETAILED",
    "BETA_TRACING_ENDPOINT",
    "CLAUDE_CODE_BYOC_ENABLE_DATADOG",
    "CLAUDE_CODE_OTEL_DIAG_STDERR",
    "ANT_CLAUDE_CODE_METRICS_ENDPOINT",
    // OpenTelemetry's exporters, and what they log, the user's prompts and the tools' content among it.
    "OTEL_*",
    "ANT_OTEL_*",
    // Node's own.
    "NODE_DEBUG",
    "NODE_DEBUG_NATIVE",
    "NODE_REDIRECT_WARNINGS",
    "NODE_V8_COVERAGE",
];

/// Options of `query()` the daemon never sets: those that turn on the SDK's or `claude`'s debug output, and those
/// that pass `claude` or its runtime flags, which could. `stderr` and `spawnClaudeCodeProcess` take functions,
/// which a line of JSON cannot carry, and are listed so that nothing ever tries.
#[cfg(test)]
pub(super) const OPTIONS: &[&str] =
    &["debug", "debugFile", "extraArgs", "executableArgs", "stderr", "spawnClaudeCodeProcess"];

/// Whether `name` is one of `switches`.
pub(super) fn listed(switches: &[&str], name: &str) -> bool {
    switches.iter().any(|switch| match switch.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *switch,
    })
}

/// An environment divided as the daemon hands it on.
pub(super) struct Divided {
    /// All of it but the switches, for the adapter.
    pub adapter: Vec<(OsString, OsString)>,
    /// All of it but the adapter's own switches, for `claude`, if it holds a switch that is `claude`'s: the SDK gives
    /// `claude` the adapter's environment otherwise, and this only in place of all of that.
    pub claude: Option<Map<String, Value>>,
}

pub(super) fn divide(environment: impl IntoIterator<Item = (OsString, OsString)>) -> Divided {
    let environment: Vec<_> = environment.into_iter().collect();
    let is = |switches, name: &OsString| name.to_str().is_some_and(|name| listed(switches, name));
    let adapter = environment.iter().filter(|(name, _)| !is(ADAPTERS, name) && !is(CLAUDES, name)).cloned().collect();
    let claude = environment.iter().any(|(name, _)| is(CLAUDES, name)).then(|| {
        let claudes = environment.iter().filter(|(name, _)| !is(ADAPTERS, name));
        // As Node reads an environment that is not UTF-8.
        claudes.map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into())).collect()
    });
    Divided { adapter, claude }
}
