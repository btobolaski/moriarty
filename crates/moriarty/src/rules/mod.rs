//! `moriarty rules` — inspect, validate, and author the bash/tool permission rules.
//!
//! These subcommands never run the hook. Most inspect, validate, or author
//! `~/.config/moriarty/tool_rules.toml` (or a `--config` override); `rules report` summarizes
//! completed hook outcomes and consults the default config only for `--current-rules`.

mod report;

// standard library
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::LazyLock,
};

// 3rd party crates
use miette::{IntoDiagnostic, WrapErr};
use regex::Regex;
use serde::Serialize;
use tabled::{Table, Tabled};

// local / workspace deps
use crate::{
    RulesCommand,
    cost_report::TimeRangeFilter,
    hooks::{
        bash_rules::{
            BashRuleEngine, EndpointAnalysis, EndpointFailureStage, EvaluationContext,
            EvaluationPurpose, FilesystemAnalysis, PolicyAnalysis, PolicyOutcome, RuleDiagnostic,
            RuleResult, default_fragments, expand_fragments,
        },
        command_split::FilterCommand,
        report::{
            CwdAggregation, HashSkipStats, ReportRow, RulesHashFilter, Selection,
            aggregate_with_cwd,
        },
        result::PreToolResult,
        tool_rules::{LocalCwdError, ToolRuleEngine, ToolRuleResult},
    },
    permission_mode::{PermissionMode, mode_restrictions_overlap},
    user_config::{
        BashRule, BashRuleAction, RedirectDirection, RedirectRuleAction, ToolRule, ToolRuleAction,
        ToolRuleCondition, UserConfig, load_user_config, load_user_config_from,
    },
};

/// Generated-pattern shape for `rules suggest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum MatchMode {
    /// A fully-literal, fully-anchored match of one observed leaf command.
    Exact,
    /// A match on just the program name (the first token).
    Prefix,
    /// One pattern per program, generalizing safe-identifier subcommands across the observed
    /// leaves into a closed alternation (`^cargo (build|check)(\s|$)`), falling back to a program
    /// prefix when the second tokens are not all simple identifiers.
    Fuzzy,
}

const SUGGESTED_DENY_REASON: &str = "Suggested deny — review before keeping";

/// Action assigned to rules emitted by `rules suggest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SuggestAction {
    Ask,
    Deny,
    Allow,
    AllowRedirect,
}

pub async fn exec_rules(cmd: RulesCommand) -> miette::Result<()> {
    match cmd {
        RulesCommand::Lint {
            config,
            json,
            strict,
        } => lint(config, json, strict).await,
        RulesCommand::Report {
            dir,
            start_time,
            end_time,
            timezone,
            directories,
            current_rules,
        } => {
            report::run(
                dir,
                start_time,
                end_time,
                timezone,
                directories,
                current_rules,
            )
            .await
        }
        RulesCommand::ListFragments { config, json } => list_fragments(config, json).await,
        RulesCommand::Schema { json } => schema(json),
        RulesCommand::Starter { json } => starter(json),
        RulesCommand::Suggest {
            dir,
            start_time,
            end_time,
            timezone,
            result,
            limit,
            min_count,
            match_mode,
            action,
            all_rules,
            rules_hash,
            json,
        } => {
            suggest(SuggestOptions {
                dir,
                start_time,
                end_time,
                timezone,
                result,
                limit,
                min_count,
                match_mode,
                action,
                all_rules,
                rules_hash,
                json,
            })
            .await
        }
        RulesCommand::Replay {
            dir,
            config,
            start_time,
            end_time,
            timezone,
            result,
            all_rules,
            rules_hash,
            json,
        } => {
            replay(ReplayOptions {
                dir,
                config,
                start_time,
                end_time,
                timezone,
                result,
                all_rules,
                rules_hash,
                json,
            })
            .await
        }
    }
}

/// One reported issue. `kind` is the diagnostic label for errors or a stable advisory label for
/// `--strict` warnings.
#[derive(Debug, Serialize, PartialEq, Eq)]
struct LintFinding {
    rule_kind: &'static str,
    rule_name: String,
    pattern: String,
    kind: String,
    message: String,
}

impl LintFinding {
    fn from_diagnostic(rule_kind: &'static str, diagnostic: &RuleDiagnostic) -> Self {
        Self {
            rule_kind,
            rule_name: diagnostic.rule_name.clone(),
            pattern: diagnostic.pattern.clone(),
            kind: diagnostic.kind.label().to_string(),
            message: diagnostic.message.clone(),
        }
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct LintReport {
    /// Rules the hook silently drops (a rule the user wrote is not in effect).
    errors: Vec<LintFinding>,
    /// `--strict` advisories: empty-mode, likely-shadowed, over-broad, and incomplete redirect policy.
    warnings: Vec<LintFinding>,
    /// Number of dropped rules; nonzero means the lint fails.
    ignored_count: usize,
}

async fn lint(config_path: Option<PathBuf>, json: bool, strict: bool) -> miette::Result<()> {
    let config = load_user_config_from(config_path.as_deref()).await?;
    let report = build_lint_report(&config, strict)?;

    if json {
        let rendered = serde_json::to_string_pretty(&report)
            .into_diagnostic()
            .wrap_err("Failed to serialize lint report")?;
        println!("{rendered}");
    } else {
        print_human(&report);
    }

    // A dropped rule means a rule the user wrote is not enforced — fail so CI catches it. Exit
    // directly (rather than returning Err) to avoid printing a miette report over the clean output.
    if report.ignored_count > 0 {
        std::process::exit(1);
    }
    Ok(())
}

fn build_lint_report(config: &UserConfig, strict: bool) -> miette::Result<LintReport> {
    let fragments = config.pattern_fragments.clone();
    let bash_rules = config.bash_rules.clone().unwrap_or_default();
    let tool_rules = config.tool_rules.clone().unwrap_or_default();

    let mut errors = Vec::new();

    let (_engine, bash_diagnostics) =
        BashRuleEngine::compile_with_diagnostics(bash_rules.clone(), fragments.clone())?;
    errors.extend(
        bash_diagnostics
            .iter()
            .map(|diagnostic| LintFinding::from_diagnostic("bash", diagnostic)),
    );

    let (_engine, tool_diagnostics) =
        ToolRuleEngine::compile_with_diagnostics(tool_rules.clone(), fragments.clone());
    errors.extend(
        tool_diagnostics
            .iter()
            .map(|diagnostic| LintFinding::from_diagnostic("tool", diagnostic)),
    );

    let warnings = if strict {
        let mut warnings = strict_bash_warnings(&bash_rules, fragments.as_ref());
        warnings.extend(empty_mode_set_warnings(&bash_rules, &tool_rules));
        warnings
    } else {
        Vec::new()
    };

    let ignored_count = errors.len();
    Ok(LintReport {
        errors,
        warnings,
        ignored_count,
    })
}

/// Best-effort `--strict` advisories over the bash rules. They are warnings, never errors.
fn strict_bash_warnings(
    rules: &[BashRule],
    user_fragments: Option<&HashMap<String, String>>,
) -> Vec<LintFinding> {
    let mut warnings = Vec::new();

    for rule in rules {
        if !is_over_broad(&rule.pattern) {
            continue;
        }
        let (kind, message) = match rule.action {
            BashRuleAction::Allow => (
                "over-broad-allow",
                "Allow rule matches effectively every command".to_string(),
            ),
            BashRuleAction::AllowRedirect {
                allow_local: false,
                direction,
            } => (
                "over-broad-redirect",
                format!(
                    "Non-local AllowRedirect rule authorizes every resolved filesystem or descriptor endpoint for direction '{}'",
                    direction.as_str()
                ),
            ),
            BashRuleAction::AllowRedirect {
                allow_local: true,
                direction,
            } => (
                "broad-local-redirect",
                format!(
                    "Local AllowRedirect rule authorizes every path within the project cwd for direction '{}'",
                    direction.as_str()
                ),
            ),
            _ => continue,
        };
        warnings.push(LintFinding {
            rule_kind: "bash",
            rule_name: rule.name.clone(),
            pattern: rule.pattern.clone(),
            kind: kind.to_string(),
            message,
        });
    }

    for rule in rules.iter().filter(|rule| {
        matches!(rule.action, BashRuleAction::Allow)
            && !rule.modes.as_ref().is_some_and(BTreeSet::is_empty)
            && !rules.iter().any(|redirect| {
                matches!(redirect.action, BashRuleAction::AllowRedirect { .. })
                    && mode_restrictions_overlap(rule.modes.as_ref(), redirect.modes.as_ref())
            })
    }) {
        warnings.push(LintFinding {
            rule_kind: "bash",
            rule_name: rule.name.clone(),
            pattern: rule.pattern.clone(),
            kind: "missing-redirect-policy".to_string(),
            message: "Command Allow rule has no mode-overlapping redirect allow policy; redirects without a matching direction will prompt"
                .to_string(),
        });
    }
    warnings.extend(shadow_warnings(rules, user_fragments));
    warnings
}

fn empty_mode_set_warnings(bash_rules: &[BashRule], tool_rules: &[ToolRule]) -> Vec<LintFinding> {
    let mut warnings = Vec::new();
    for rule in bash_rules
        .iter()
        .filter(|rule| rule.modes.as_ref().is_some_and(BTreeSet::is_empty))
    {
        warnings.push(LintFinding {
            rule_kind: "bash",
            rule_name: rule.name.clone(),
            pattern: rule.pattern.clone(),
            kind: "empty-modes".to_string(),
            message: "modes = [] makes this rule permanently ineligible".to_string(),
        });
    }
    for rule in tool_rules
        .iter()
        .filter(|rule| rule.modes.as_ref().is_some_and(BTreeSet::is_empty))
    {
        warnings.push(LintFinding {
            rule_kind: "tool",
            rule_name: rule.name.clone(),
            pattern: rule.pattern.clone().unwrap_or_else(|| rule.tool.clone()),
            kind: "empty-modes".to_string(),
            message: "modes = [] makes this rule permanently ineligible".to_string(),
        });
    }
    warnings
}

/// Flags a rule when an earlier rule's regex matches a literal probe derived from this rule's
/// pattern — i.e. the earlier rule fires first and this one is unreachable for that input. This is
/// deliberately approximate (a single literal probe per rule), so it can miss or over-report.
fn shadow_warnings(
    rules: &[BashRule],
    user_fragments: Option<&HashMap<String, String>>,
) -> Vec<LintFinding> {
    let mut fragments = default_fragments();
    if let Some(user_fragments) = user_fragments {
        fragments.extend(user_fragments.clone());
    }

    // Only successfully-compiling rules participate; rules that fail to compile are already errors.
    let compiled: Vec<(&BashRule, Regex)> = rules
        .iter()
        .filter_map(|rule| {
            let expanded = expand_fragments(&rule.pattern, &fragments).ok()?;
            Regex::new(&expanded).ok().map(|regex| (rule, regex))
        })
        .collect();

    let mut warnings = Vec::new();
    for (later_index, (later_rule, _)) in compiled.iter().enumerate() {
        let probe = literal_probe(&later_rule.pattern);
        if probe.is_empty() {
            continue;
        }
        if let Some((earlier_rule, _)) =
            compiled[..later_index]
                .iter()
                .find(|(earlier_rule, earlier_regex)| {
                    bash_rule_can_shadow(earlier_rule, later_rule)
                        && mode_restrictions_overlap(
                            earlier_rule.modes.as_ref(),
                            later_rule.modes.as_ref(),
                        )
                        && earlier_regex.is_match(&probe)
                })
        {
            warnings.push(LintFinding {
                rule_kind: "bash",
                rule_name: later_rule.name.clone(),
                pattern: later_rule.pattern.clone(),
                kind: "shadowed".to_string(),
                message: format!(
                    "Likely shadowed by earlier rule '{}' (best-effort heuristic)",
                    earlier_rule.name
                ),
            });
        }
    }
    warnings
}

fn bash_rule_can_shadow(earlier: &BashRule, later: &BashRule) -> bool {
    match (
        RedirectRuleAction::from_config(&earlier.action),
        RedirectRuleAction::from_config(&later.action),
    ) {
        (Some(earlier), Some(later)) => RedirectDirection::ALL.into_iter().all(|direction| {
            // Non-filesystem endpoints cannot be local, so `(false, true)` is not a distinct class.
            [(true, true), (true, false), (false, false)]
                .into_iter()
                .all(|(is_filesystem, is_local)| {
                    !later.matches(direction, is_filesystem, is_local)
                        || earlier.matches(direction, is_filesystem, is_local)
                })
        }),
        (Some(_), None) | (None, Some(_)) => false,
        (None, None) => true,
    }
}

fn is_over_broad(pattern: &str) -> bool {
    matches!(pattern.trim(), "" | ".*" | "^.*$" | "^.*" | ".*$")
}

/// Derives a representative literal string from a regex by stripping anchors/word-boundaries and
/// unescaping the common escapes that appear in rule patterns. Used only as a shadow-detection
/// probe, so an imperfect result simply yields a weaker (still safe) heuristic.
fn literal_probe(pattern: &str) -> String {
    let trimmed = pattern.trim();
    let trimmed = trimmed.strip_prefix('^').unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix('$').unwrap_or(trimmed);
    trimmed
        .replace(r"\b", "")
        .replace(r"\s", " ")
        .replace(r"\.", ".")
        .replace(r"\/", "/")
        .replace(r"\-", "-")
        .replace('\\', "")
}

fn print_human(report: &LintReport) {
    for finding in &report.errors {
        println!(
            "ERROR  {} rule '{}' [{}]: {}",
            finding.rule_kind, finding.rule_name, finding.kind, finding.message
        );
        if !finding.pattern.is_empty() {
            println!("         pattern: {}", finding.pattern);
        }
    }
    for finding in &report.warnings {
        println!(
            "WARN   {} rule '{}' [{}]: {}",
            finding.rule_kind, finding.rule_name, finding.kind, finding.message
        );
    }
    if report.errors.is_empty() && report.warnings.is_empty() {
        println!("No issues found.");
    }
    println!();
    println!(
        "{} rule(s) will be silently ignored by the hook.",
        report.ignored_count
    );
}

// ===== rules list-fragments =====

#[derive(Debug, Serialize, Tabled, PartialEq, Eq)]
struct FragmentRow {
    #[tabled(rename = "Fragment")]
    name: String,
    #[tabled(rename = "Source")]
    source: &'static str,
    #[tabled(rename = "Value")]
    value: String,
}

/// Merges built-in default fragments with the user's `pattern_fragments`, marking which source
/// each came from (a user fragment overriding a default is reported as `user`).
fn fragment_rows(user: Option<&HashMap<String, String>>) -> Vec<FragmentRow> {
    let defaults = default_fragments();
    let mut names: BTreeSet<String> = defaults.keys().cloned().collect();
    if let Some(user) = user {
        names.extend(user.keys().cloned());
    }

    names
        .into_iter()
        .map(|name| match user.and_then(|user| user.get(&name)) {
            Some(value) => FragmentRow {
                name,
                source: "user",
                value: value.clone(),
            },
            None => FragmentRow {
                value: defaults.get(&name).cloned().unwrap_or_default(),
                name,
                source: "default",
            },
        })
        .collect()
}

async fn list_fragments(config_path: Option<PathBuf>, json: bool) -> miette::Result<()> {
    let config = load_user_config_from(config_path.as_deref()).await?;
    let rows = fragment_rows(config.pattern_fragments.as_ref());

    if json {
        let rendered = serde_json::to_string_pretty(&rows)
            .into_diagnostic()
            .wrap_err("Failed to serialize fragments")?;
        println!("{rendered}");
    } else {
        println!("{}", Table::new(&rows));
        println!();
        println!(
            "Reference a fragment in any rule pattern with {{{{name}}}}; it is expanded before the regex compiles."
        );
    }
    Ok(())
}

// ===== rules schema =====

/// Canonical example config exercising every rule kind and action variant. Kept in sync with the
/// config types by the `schema_round_trips_through_user_config` test.
const SCHEMA_TOML: &str = r#"# Trusted shell variables eligible for conservative path-alias analysis.
bash_path_aliases = ["P"]
# Opt in to denying other eligible leading alias names (default: false).
bash_path_aliases_deny_unconfigured = true

# Reusable regex fragments, referenced from patterns as {{name}}.
[pattern_fragments]
safe_chars = "[^|&;$`]"

# bash_rules permission Bash commands. The hook splits compound commands and evaluates each leaf.
[[bash_rules]]
name = "deny-rm-rf"
pattern = "^rm\\s+-rf\\b"
action = { type = "Deny", value = "Dangerous recursive delete" }

[[bash_rules]]
name = "add-docker-dry-run"
pattern = "^(docker\\s+system\\s+prune)$"
action = { type = "Modify", value = "$1 --dry-run" }

[[bash_rules]]
name = "allow-ls"
pattern = "^ls\\b"
modes = ["default", "plan"]
action = { type = "Allow" }

# Redirect rules govern endpoints only; existing AllowRedirect rules default to output.
[[bash_rules]]
name = "allow-project-build-redirects"
pattern = "^build/"
action = { type = "AllowRedirect", allow_local = true }

[[bash_rules]]
name = "allow-tool-cache-redirects"
pattern = "^~/.cache/tool/"
action = { type = "AllowRedirect" }

[[bash_rules]]
name = "deny-secret-input"
pattern = "^secrets/"
action = { type = "DenyRedirect", value = "Secrets cannot be redirect inputs", direction = "input" }

[[bash_rules]]
name = "allow-fixture-input"
pattern = "^fixtures/"
action = { type = "AllowRedirect", allow_local = true, direction = "input" }

[[bash_rules]]
name = "allow-dev-null-redirect"
pattern = "^/dev/null$"
action = { type = "AllowRedirect" }

[[bash_rules]]
name = "allow-stdout-descriptor"
pattern = "^&1$"
action = { type = "AllowRedirect" }

[[bash_rules]]
name = "ask-docker"
pattern = "^docker\\b"
action = { type = "Ask" }

[[bash_rules]]
name = "strip-cargo-doc-open"
pattern = "^cargo doc\\b"
action = { type = "ArgumentFilter", remove = ["--open"], reason = "Browser flag removed" }

# tool_rules permission any tool call (Read, Write, Edit, …); first match wins.
[[tool_rules]]
name = "allow-read"
tool = "Read"
action = { type = "Allow" }

[[tool_rules]]
name = "deny-env-write"
tool = "Write"
field = "file_path"
pattern = "\\.env$"
action = { type = "Deny", value = "Cannot write .env files" }

[[tool_rules]]
name = "ask-local-edit"
tool = "Edit"
modes = ["acceptEdits", "auto", "dontAsk", "bypassPermissions"]
allow_local = true
action = { type = "Ask" }

[[tool_rules]]
name = "ask-conditional-grep"
tool = "Grep"
conditions = [
  { type = "Present", field = "pattern" },
  { type = "Absent", field = "multiline" },
  { type = "Equals", field = "output_mode", value = "files_with_matches" },
  { type = "Matches", field = "path", pattern = "^src/" },
]
action = { type = "Ask" }
"#;

fn schema(json: bool) -> miette::Result<()> {
    if json {
        let config: UserConfig = toml::from_str(SCHEMA_TOML)
            .into_diagnostic()
            .wrap_err("schema example is not valid config")?;
        let rendered = serde_json::to_string_pretty(&config)
            .into_diagnostic()
            .wrap_err("Failed to serialize schema config")?;
        println!("{rendered}");
    } else {
        print!("{SCHEMA_TOML}");
    }
    Ok(())
}

// ===== rules starter =====

/// Common read-only commands that are safe to auto-allow once compound splitting has separated
/// them from any operators. Redirect endpoints still require their own redirect-domain rule.
const STARTER_COMMANDS: &[&str] = &[
    "echo", "ls", "cat", "head", "tail", "wc", "sort", "uniq", "grep", "rg", "pwd", "which",
    "file", "stat", "basename", "dirname", "true", "date", "env",
];

fn starter_rules() -> Vec<BashRule> {
    let mut rules: Vec<_> = STARTER_COMMANDS
        .iter()
        .map(|command| BashRule {
            name: format!("allow-{command}"),
            // `\b` after the program name matches `echo`, `echo hi`, and `echo "x"` but not
            // `echoes`. Operators are already split off, so no `{{safe_arg}}` exclusion is needed.
            pattern: format!(r"^{command}\b"),
            modes: None,
            action: BashRuleAction::Allow,
        })
        .collect();
    rules.push(BashRule {
        name: "allow-dev-null-redirect".to_string(),
        pattern: r"^/dev/null$".to_string(),
        modes: None,
        action: BashRuleAction::AllowRedirect {
            allow_local: false,
            direction: RedirectDirection::Output,
        },
    });
    rules.push(BashRule {
        name: "allow-standard-descriptor-redirects".to_string(),
        pattern: r"^&(1|2|-)$".to_string(),
        modes: None,
        action: BashRuleAction::AllowRedirect {
            allow_local: false,
            direction: RedirectDirection::Output,
        },
    });
    rules.push(BashRule {
        name: "allow-stdin-descriptor-redirect".to_string(),
        pattern: r"^&0$".to_string(),
        modes: None,
        action: BashRuleAction::AllowRedirect {
            allow_local: false,
            direction: RedirectDirection::Input,
        },
    });
    rules
}

fn starter(json: bool) -> miette::Result<()> {
    let rules = starter_rules();

    if json {
        let rendered = serde_json::to_string_pretty(&rules)
            .into_diagnostic()
            .wrap_err("Failed to serialize starter rules")?;
        println!("{rendered}");
        return Ok(());
    }

    let config = UserConfig {
        pattern_fragments: None,
        bash_path_aliases_deny_unconfigured: false,
        bash_path_aliases: BTreeSet::new(),
        bash_rules: Some(rules),
        tool_rules: None,
    };
    let toml = toml::to_string_pretty(&config)
        .into_diagnostic()
        .wrap_err("Failed to render starter rules")?;

    println!("# Starter pack: allow-rules for common read-only commands.");
    println!("# The compound splitter evaluates each leaf of a command independently, so these");
    println!("# simple prefix patterns stay safe inside `&&` / `||` / `|` / `;` chains.");
    println!(
        "# Redirect endpoints require separate rules; this pack includes output descriptors and stdin input duplication."
    );
    println!();
    print!("{toml}");
    Ok(())
}

// ===== rules suggest =====

/// A grouped struct keeps `suggest` under clippy's argument-count limit and mirrors the CLI fields.
struct SuggestOptions {
    dir: Option<PathBuf>,
    start_time: Option<String>,
    end_time: Option<String>,
    timezone: String,
    result: Option<PreToolResult>,
    limit: usize,
    min_count: u64,
    match_mode: MatchMode,
    action: Option<SuggestAction>,
    all_rules: bool,
    rules_hash: Option<String>,
    json: bool,
}

/// Mirrors the `rules replay` CLI fields; grouped to stay under clippy's argument-count limit.
struct ReplayOptions {
    dir: Option<PathBuf>,
    config: Option<PathBuf>,
    start_time: Option<String>,
    end_time: Option<String>,
    timezone: String,
    result: Option<PreToolResult>,
    all_rules: bool,
    rules_hash: Option<String>,
    json: bool,
}

/// Resolves how `replay`/`suggest` scope recorded history to a rule set, returning the filter plus
/// the hash to display (`None` under `--all-rules`). The default — neither `--all-rules` nor an
/// explicit `--rules-hash` — is the rule set currently installed at the default config path, which
/// for `replay` is the migration *source*, independent of any `--config` candidate being tested.
/// `rules report` inverts its `--current-rules` flag into `all_rules` because that command defaults
/// to all history rather than the active rule set.
async fn resolve_hash_filter(
    all_rules: bool,
    rules_hash: Option<String>,
) -> miette::Result<(RulesHashFilter, Option<String>)> {
    if all_rules {
        return Ok((RulesHashFilter::Any, None));
    }
    if let Some(hash) = rules_hash {
        return Ok((RulesHashFilter::Only(hash.clone()), Some(hash)));
    }
    let active_hash = load_user_config().await?.effective_hash();
    Ok((
        RulesHashFilter::Only(active_hash.clone()),
        Some(active_hash),
    ))
}

fn rules_hash_skip_note(skipped: &HashSkipStats) -> String {
    format!(
        "skipped {} record(s) from other rule sets and {} without a recorded rule hash",
        skipped.other_rules, skipped.no_hash
    )
}

/// A filtered run must never silently look like it covered all of history, so suggest output modes
/// and human replay share this scope line.
fn rules_scope_note(active_hash: &Option<String>, skipped: &HashSkipStats) -> String {
    match active_hash {
        None => "Rule set: all (--all-rules); no hash filter applied.".to_string(),
        Some(hash) => format!(
            "Rule set: {hash}; {} (use --all-rules to include them).",
            rules_hash_skip_note(skipped)
        ),
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(untagged)]
enum Suggestion {
    Bash(BashSuggestion),
    Tool { rule: ToolRule, count: u64 },
}

impl Suggestion {
    fn count(&self) -> u64 {
        match self {
            Self::Bash(bash) => bash.count,
            Self::Tool { count, .. } => *count,
        }
    }
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct BashSuggestion {
    rule: BashRule,
    count: u64,
    /// Every recorded command that contributed to this suggestion, so a generalized (prefix/fuzzy)
    /// or shared-leaf pattern is reviewable against what was actually observed.
    observed_commands: Vec<String>,
}

/// Returns suggestions and a scope note without rendering, so callers can assert on the raw
/// results without capturing stdout.
async fn collect_suggestions(opts: &SuggestOptions) -> miette::Result<(Vec<Suggestion>, String)> {
    let action = opts
        .action
        .unwrap_or_else(|| default_action(opts.result.unwrap_or(PreToolResult::Ask)));

    // Auto-authorization suggestions must never generalize beyond observed commands or targets.
    if !matches!(opts.match_mode, MatchMode::Exact) {
        let label = match action {
            SuggestAction::Allow => "Allow",
            SuggestAction::AllowRedirect => "AllowRedirect",
            _ => "",
        };
        if !label.is_empty() {
            return Err(miette::miette!(
                "Refusing to suggest {label} rules with --match {}; use --match exact for {label} rules",
                match_mode_label(opts.match_mode)
            ));
        }
    }

    let filter = TimeRangeFilter::new(
        opts.start_time.clone(),
        opts.end_time.clone(),
        crate::cost_report::parse_timezone(&opts.timezone)?,
    )?;
    let (hash_filter, active_hash) =
        resolve_hash_filter(opts.all_rules, opts.rules_hash.clone()).await?;
    let tool_action = match action {
        SuggestAction::Allow => Some(ToolRuleAction::Allow),
        SuggestAction::Ask => Some(ToolRuleAction::Ask),
        SuggestAction::Deny => Some(ToolRuleAction::Deny {
            value: SUGGESTED_DENY_REASON.into(),
        }),
        SuggestAction::AllowRedirect => None,
    };
    let mut config = load_user_config().await?;
    let tool_engine = ToolRuleEngine::from_config(
        config.tool_rules.take().unwrap_or_default(),
        config.pattern_fragments.clone(),
    );
    let engine = BashRuleEngine::from_config(config)?;
    let CwdAggregation { rows, skipped } = aggregate_with_cwd(
        opts.dir.clone(),
        &filter,
        Selection::Suggest {
            result: opts.result,
            bash_only: tool_action.is_none(),
        },
        &hash_filter,
    )
    .await?;
    let skipped_no_cwd: u64 = rows
        .iter()
        .filter(|row| {
            row.cwd.is_empty() && (row.tool_name != "Bash" || row.bash_command().is_some())
        })
        .map(|row| row.count)
        .sum();
    let mut scope = rules_scope_note(&active_hash, &skipped);
    let suggestions = if let Some(tool_action) = tool_action {
        let bash = build_suggestions(&rows, opts.match_mode, action, opts.min_count, &engine);
        let mut suggestions: Vec<_> = bash.into_iter().map(Suggestion::Bash).collect();
        let (tools, unavailable) =
            build_tool_suggestions(&rows, tool_action, opts.min_count, &tool_engine).await?;
        suggestions.extend(tools);
        // Stable sort retains Bash tie order, followed by tool name and key-sorted input.
        suggestions.sort_by_key(|s| Reverse(s.count()));
        suggestions.truncate(opts.limit);
        if unavailable > 0 {
            scope.push_str(&format!(" Skipped {unavailable} historical record(s) whose recorded cwd was unavailable for tool locality checks."));
        }
        suggestions
    } else {
        scope.push_str(
            " Local redirect patterns are cwd-relative and therefore apply in every project.",
        );
        build_redirect_suggestions(&rows, opts.min_count, opts.limit, &engine)
            .into_iter()
            .map(Suggestion::Bash)
            .collect()
    };
    if skipped_no_cwd > 0 {
        scope.push_str(&format!(
            " Skipped {skipped_no_cwd} historical record(s) without a recorded cwd (missing metadata, before policy evaluation)."
        ));
    }
    Ok((suggestions, scope))
}

async fn suggest(opts: SuggestOptions) -> miette::Result<()> {
    let (stdout, stderr) = suggestion_output(&opts).await?;
    eprint!("{stderr}");
    print!("{stdout}");
    Ok(())
}

async fn suggestion_output(opts: &SuggestOptions) -> miette::Result<(String, String)> {
    let (suggestions, scope) = collect_suggestions(opts).await?;
    let mut stderr = String::new();
    if suggestions
        .iter()
        .any(|s| matches!(s, Suggestion::Tool { .. }))
    {
        stderr.push_str("Review tool rules before sharing or installing: conditions can contain sensitive logged values, and extra top-level fields are not constrained.\n");
    }
    if opts.json {
        // The scope note goes to stderr so stdout stays the suggestions array that callers parse.
        stderr.push_str(&scope);
        stderr.push('\n');
        let rendered = serde_json::to_string_pretty(&suggestions)
            .into_diagnostic()
            .wrap_err("Failed to serialize suggestions")?;
        return Ok((format!("{rendered}\n"), stderr));
    }

    if suggestions.is_empty() {
        return Ok((
            format!("# {scope}\n# No eligible rule suggestions.\n"),
            stderr,
        ));
    }

    let mut config = UserConfig::default();
    for suggestion in suggestions {
        match suggestion {
            Suggestion::Bash(bash) => config.bash_rules.get_or_insert_default().push(bash.rule),
            Suggestion::Tool { rule, .. } => config.tool_rules.get_or_insert_default().push(rule),
        }
    }
    let toml = toml::to_string_pretty(&config)
        .into_diagnostic()
        .wrap_err("Failed to render suggestions")?;

    Ok((
        format!(
            "# Suggested rules from the hook logs. Review before adding them to tool_rules.toml.\n# {scope}\n# Re-run with --json to see how many events support each rule.\n\n{toml}"
        ),
        stderr,
    ))
}

/// When `--action` is unspecified, mirror the mined outcome: deny-derived suggestions default to
/// Deny, everything else to Ask (so a frequently-prompted command becomes an explicit decision).
fn default_action(result: PreToolResult) -> SuggestAction {
    match result {
        PreToolResult::Deny => SuggestAction::Deny,
        _ => SuggestAction::Ask,
    }
}

fn match_mode_label(mode: MatchMode) -> &'static str {
    match mode {
        MatchMode::Exact => "exact",
        MatchMode::Prefix => "prefix",
        MatchMode::Fuzzy => "fuzzy",
    }
}

struct ObservedGroup {
    count: u64,
    observed: BTreeSet<String>,
    /// `None` is sticky because any mode-less contributor requires an unrestricted suggestion;
    /// otherwise this set is the union of every recorded contributing mode.
    modes: Option<BTreeSet<PermissionMode>>,
}

impl Default for ObservedGroup {
    fn default() -> Self {
        Self {
            count: 0,
            observed: BTreeSet::new(),
            modes: Some(BTreeSet::new()),
        }
    }
}

impl ObservedGroup {
    fn absorb(&mut self, count: u64, observed_command: &str, mode: Option<PermissionMode>) {
        self.observed.insert(observed_command.to_string());
        self.absorb_evidence(count, mode);
    }

    fn absorb_evidence(&mut self, count: u64, mode: Option<PermissionMode>) {
        self.count += count;
        match mode {
            Some(mode) => {
                if let Some(modes) = &mut self.modes {
                    modes.insert(mode);
                }
            }
            None => self.modes = None,
        }
    }

    fn merge(&mut self, other: &ObservedGroup) {
        self.count += other.count;
        self.observed.extend(other.observed.iter().cloned());
        match &other.modes {
            Some(other_modes) => {
                if let Some(modes) = &mut self.modes {
                    modes.extend(other_modes.iter().cloned());
                }
            }
            None => self.modes = None,
        }
    }

    fn rule_modes(&self) -> Option<BTreeSet<PermissionMode>> {
        self.modes
            .as_ref()
            .filter(|modes| !modes.is_empty())
            .cloned()
    }
}

async fn build_tool_suggestions(
    rows: &[ReportRow],
    action: ToolRuleAction,
    min_count: u64,
    engine: &ToolRuleEngine,
) -> miette::Result<(Vec<Suggestion>, u64)> {
    let mut groups = BTreeMap::new();
    let mut unavailable = 0;
    for row in rows {
        let Some(fields) = row.arguments.as_object() else {
            continue;
        };
        if row.cwd.is_empty()
            || matches!(row.tool_name.as_str(), "" | "*" | "Bash")
            || fields.is_empty()
        {
            continue;
        }
        let key = (row.tool_name.as_str(), row.arguments.to_string());
        let candidate = groups.entry(key).or_insert_with(|| {
            let rule = tool_candidate(&row.tool_name, fields, action.clone());
            tool_rule_is_loadable(&rule).then(|| (rule, ObservedGroup::default()))
        });
        let Some((_, group)) = candidate else {
            continue;
        };
        match engine
            .apply_rules_checked(
                &row.tool_name,
                &row.arguments,
                &row.cwd,
                row.permission_mode.as_ref(),
            )
            .await
        {
            Ok(ToolRuleResult::Allowed { .. }) => continue,
            Ok(_) => {}
            // Only a vanished recorded cwd makes coverage unknowable for this row alone.
            // Timeout and permission errors are evaluation failures, not missing history.
            Err(e)
                if e.downcast_ref::<LocalCwdError>()
                    .is_some_and(LocalCwdError::is_not_found) =>
            {
                unavailable += row.count;
                continue;
            }
            Err(e) => return Err(e),
        }
        group.absorb_evidence(row.count, row.permission_mode.clone());
    }
    let mut suggestions = Vec::new();
    for (mut rule, group) in groups.into_values().flatten() {
        // A validated key can still lose every event to active policy or a deleted cwd.
        if group.count < min_count.max(1) {
            continue;
        }
        // Modes serialize as a flat set of validated strings, independent of the input conditions.
        rule.modes = group.rule_modes();
        suggestions.push(Suggestion::Tool {
            rule,
            count: group.count,
        });
    }
    Ok((suggestions, unavailable))
}

// Null fields can disappear in TOML, and even renderable rules can exceed the reader's
// nesting limit. Neither kind of input should trigger a historical locality check.
fn tool_rule_is_loadable(rule: &ToolRule) -> bool {
    let config = UserConfig {
        tool_rules: Some(vec![rule.clone()]),
        ..Default::default()
    };
    toml::to_string_pretty(&config)
        .ok()
        .and_then(|rendered| toml::from_str::<UserConfig>(&rendered).ok())
        .is_some_and(|loaded| loaded == config)
}

fn tool_candidate(
    tool: &str,
    input: &serde_json::Map<String, serde_json::Value>,
    action: ToolRuleAction,
) -> ToolRule {
    ToolRule {
        name: format!(
            "suggested-tool-{}",
            short_hash(&serde_json::json!([tool, input]).to_string())
        ),
        tool: tool.to_owned(),
        modes: None,
        allow_local: false,
        field: None,
        pattern: None,
        conditions: input
            .iter()
            .map(|(field, value)| ToolRuleCondition::Equals {
                field: field.clone(),
                value: value.clone(),
            })
            .collect(),
        action,
    }
}

struct ObservedLeaf {
    group: ObservedGroup,
    filter_command: Option<FilterCommand>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct RedirectTargetKey {
    match_text: String,
    is_local: bool,
    direction: RedirectDirection,
}

/// Pure core of `suggest`: turns aggregated Bash rows into anchored rule suggestions.
///
/// Each observed command is first split into the leaf simple-commands the hook actually evaluates
/// (with the row's recorded cwd, so leaves are normalized exactly as they were matched), because a
/// whole-compound literal like `^git status && ls$` can never match the per-leaf engine. Counts for
/// the same leaf are summed across every compound it appeared in. A command the splitter bails on is
/// kept whole — the hook cannot analyze it either, so only a whole-command pattern is meaningful.
fn build_suggestions(
    rows: &[ReportRow],
    match_mode: MatchMode,
    action: SuggestAction,
    min_count: u64,
    engine: &BashRuleEngine,
) -> Vec<BashSuggestion> {
    let mut leaves: BTreeMap<String, ObservedLeaf> = BTreeMap::new();
    let mut contexts = BTreeMap::new();
    for row in rows {
        if row.cwd.is_empty() {
            continue;
        }
        let Some(command) = row.bash_command() else {
            continue;
        };
        // A leaf repeated within one compound counts once per recorded occurrence, not once per
        // appearance, so the count still reflects how often the user saw a prompt.
        let context = contexts
            .entry((row.cwd.clone(), row.permission_mode.clone()))
            .or_insert_with(|| EvaluationContext::new(&row.cwd, row.permission_mode.clone()));
        let analysis = engine.evaluate_original(command, context, EvaluationPurpose::Decision);
        let texts: BTreeMap<String, Option<FilterCommand>> = match &analysis {
            PolicyAnalysis::Leaves(parts) => parts
                .iter()
                .filter(|leaf| {
                    let already_allowed = if matches!(action, SuggestAction::Allow) {
                        leaf.source_command_allowed()
                    } else {
                        matches!(leaf.outcome(), PolicyOutcome::Allow { .. })
                    };
                    leaf.identity().requires_confirmation().is_none() && !already_allowed
                })
                .map(|leaf| {
                    (
                        leaf.identity().normalized().to_string(),
                        leaf.identity().command_shape().cloned(),
                    )
                })
                .collect(),
            PolicyAnalysis::AliasDeny { .. } => continue,
            PolicyAnalysis::Bail { .. } => BTreeMap::from([(command.to_string(), None)]),
        };
        for (text, filter_command) in texts {
            leaves
                .entry(text)
                .or_insert_with(|| ObservedLeaf {
                    group: ObservedGroup::default(),
                    filter_command,
                })
                .group
                .absorb(row.count, command, row.permission_mode.clone());
        }
    }

    // One candidate per generated pattern: exact mode yields one per leaf; prefix/fuzzy cluster all
    // of a program's leaves into one pattern, merging their counts and observed commands.
    let mut patterns: BTreeMap<String, (String, ObservedGroup)> = BTreeMap::new();
    match match_mode {
        MatchMode::Exact => {
            for (text, leaf) in &leaves {
                let pattern = format!("^{}$", regex::escape(text));
                let entry = patterns.entry(pattern).or_insert_with(|| {
                    (
                        exact_program_name(text, leaf.filter_command.as_ref()),
                        ObservedGroup::default(),
                    )
                });
                entry.1.merge(&leaf.group);
            }
        }
        MatchMode::Prefix => {
            for (program, cluster) in cluster_by_program(&leaves) {
                let pattern = format!(r"^{}(\s|$)", regex::escape(&program));
                let entry = patterns
                    .entry(pattern)
                    .or_insert_with(|| (program_name(Some(&program)), ObservedGroup::default()));
                entry.1.merge(&cluster.merged);
            }
        }
        MatchMode::Fuzzy => {
            for (program, cluster) in cluster_by_program(&leaves) {
                let pattern = fuzzy_pattern(&program, &cluster.subcommands);
                let entry = patterns
                    .entry(pattern)
                    .or_insert_with(|| (program_name(Some(&program)), ObservedGroup::default()));
                entry.1.merge(&cluster.merged);
            }
        }
    }

    patterns
        .into_iter()
        .filter(|(_, (_, group))| group.count >= min_count)
        .map(|(pattern, (program, group))| BashSuggestion {
            rule: BashRule {
                name: format!("suggested-{}-{}", program, short_hash(&pattern)),
                pattern,
                modes: group.rule_modes(),
                action: to_bash_action(action),
            },
            count: group.count,
            observed_commands: group.observed.into_iter().collect(),
        })
        .collect()
}

/// Redirect mining is exclusively Bash: no ordinary candidates compete for this limit.
fn build_redirect_suggestions(
    rows: &[ReportRow],
    min_count: u64,
    limit: usize,
    engine: &BashRuleEngine,
) -> Vec<BashSuggestion> {
    let mut targets: BTreeMap<RedirectTargetKey, ObservedGroup> = BTreeMap::new();
    let mut contexts = BTreeMap::new();
    for row in rows {
        if row.cwd.is_empty() {
            continue;
        }
        let Some(command) = row.bash_command() else {
            continue;
        };
        let context = contexts
            .entry((row.cwd.clone(), row.permission_mode.clone()))
            .or_insert_with(|| EvaluationContext::new(&row.cwd, row.permission_mode.clone()));
        let analysis = engine.evaluate_original(command, context, EvaluationPurpose::Decision);
        let Some(leaves) = analysis.leaves() else {
            continue;
        };
        let mut observed_targets = BTreeSet::new();
        for leaf in leaves {
            if !leaf.source_command_allowed() || leaf.identity().requires_confirmation().is_some() {
                continue;
            }
            let Some(endpoints) = leaf.endpoints().analyzed() else {
                continue;
            };
            if endpoints.iter().any(|endpoint| {
                endpoint.failure_stage() == Some(EndpointFailureStage::StaticAnalysis)
            }) {
                continue;
            }
            for endpoint in endpoints {
                let direction = endpoint.direction();
                match endpoint {
                    EndpointAnalysis::Descriptor {
                        match_text,
                        matched_rule: None,
                        ..
                    } => {
                        observed_targets.insert(RedirectTargetKey {
                            match_text: match_text.clone(),
                            is_local: false,
                            direction,
                        });
                    }
                    EndpointAnalysis::Filesystem {
                        resolution:
                            FilesystemAnalysis::Resolved {
                                target,
                                matched_rule: None,
                            },
                        ..
                    } => {
                        observed_targets.insert(RedirectTargetKey {
                            match_text: target.match_text().to_string(),
                            is_local: target.kind().is_filesystem() && target.is_local(),
                            direction,
                        });
                    }
                    EndpointAnalysis::Descriptor { .. } | EndpointAnalysis::Filesystem { .. } => {}
                }
            }
        }
        for target in observed_targets {
            targets.entry(target).or_default().absorb(
                row.count,
                command,
                row.permission_mode.clone(),
            );
        }
    }

    let mut suggestions: Vec<_> = targets
        .into_iter()
        .filter(|(_, group)| group.count >= min_count)
        .map(|(target, group)| {
            let RedirectTargetKey {
                match_text,
                is_local,
                direction,
            } = target;
            let pattern = format!("^{}$", regex::escape(&match_text));
            BashSuggestion {
                rule: BashRule {
                    name: redirect_suggestion_name(&pattern, is_local, direction),
                    pattern,
                    modes: group.rule_modes(),
                    action: BashRuleAction::AllowRedirect {
                        allow_local: is_local,
                        direction,
                    },
                },
                count: group.count,
                observed_commands: group.observed.into_iter().collect(),
            }
        })
        .collect();
    suggestions.sort_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.rule.pattern.cmp(&right.rule.pattern))
    });
    suggestions.truncate(limit);
    suggestions
}

/// One program's worth of observed leaves for prefix/fuzzy clustering.
#[derive(Default)]
struct ProgramCluster {
    merged: ObservedGroup,
    /// The second token of every leaf, or `None` for a leaf with no second token (bare program) or
    /// one whose tokens cannot be parsed — either disqualifies the cluster from an alternation.
    subcommands: Vec<Option<String>>,
}

/// Groups leaves whose normalized match text starts with their brush-parsed program. Other leaves
/// cannot match a program-anchored pattern, so prefix and fuzzy suggestions omit them.
fn cluster_by_program(leaves: &BTreeMap<String, ObservedLeaf>) -> BTreeMap<String, ProgramCluster> {
    let mut clusters: BTreeMap<String, ProgramCluster> = BTreeMap::new();
    for (text, leaf) in leaves {
        let Some(command) = leaf.filter_command.as_ref().filter(|command| {
            text.strip_prefix(&command.program.value)
                .is_some_and(|suffix| suffix.is_empty() || suffix.starts_with(char::is_whitespace))
        }) else {
            continue;
        };
        let cluster = clusters.entry(command.program.value.clone()).or_default();
        cluster.merged.merge(&leaf.group);
        cluster.subcommands.push(
            command
                .arguments
                .first()
                .map(|argument| argument.value.clone()),
        );
    }
    clusters
}

/// Generalizes one program's observed leaves: when every leaf has a simple-identifier second token
/// (`cargo build`, `cargo check`), the distinct subcommands form a closed alternation; any bare
/// invocation, flag, path, or other non-identifier second token falls back to a program prefix. The
/// alternation never widens beyond tokens that were actually observed.
fn fuzzy_pattern(program: &str, subcommands: &[Option<String>]) -> String {
    static IDENTIFIER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("^[a-zA-Z][a-zA-Z0-9_-]*$").expect("static regex is valid"));
    let all_safe = !subcommands.is_empty()
        && subcommands
            .iter()
            .all(|sub| sub.as_deref().is_some_and(|sub| IDENTIFIER.is_match(sub)));
    if !all_safe {
        return format!(r"^{}(\s|$)", regex::escape(program));
    }

    let distinct: BTreeSet<&str> = subcommands.iter().flatten().map(String::as_str).collect();
    let alternation = distinct
        .into_iter()
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join("|");
    format!(r"^{} ({})(\s|$)", regex::escape(program), alternation)
}

fn exact_program_name(command: &str, filter_command: Option<&FilterCommand>) -> String {
    // The raw fallback affects only a cosmetic label; bailed text never informs matching policy.
    program_name(
        filter_command
            .map(|command| command.program.value.as_str())
            .or_else(|| command.split_whitespace().next()),
    )
}

/// The command's program basename, for a readable rule name (`/usr/bin/ls` → `ls`).
fn program_name(program: Option<&str>) -> String {
    program
        .and_then(|program| program.rsplit('/').next())
        .filter(|program| !program.is_empty())
        .unwrap_or("cmd")
        .to_string()
}

/// Keep names stable across ranking changes without embedding the recorded arguments.
fn short_hash(identity: &str) -> String {
    crate::hashing::hash_string(identity)
        .strip_prefix("sha256:")
        .unwrap_or_default()
        .chars()
        .take(8)
        .collect()
}

fn redirect_suggestion_name(
    pattern: &str,
    allow_local: bool,
    direction: RedirectDirection,
) -> String {
    let identity = format!(
        "{pattern}\nallow_local={allow_local}\ndirection={}",
        direction.as_str()
    );
    format!("suggested-redirect-{}", short_hash(&identity))
}

fn to_bash_action(action: SuggestAction) -> BashRuleAction {
    match action {
        SuggestAction::Ask => BashRuleAction::Ask,
        SuggestAction::Allow => BashRuleAction::Allow,
        SuggestAction::AllowRedirect => {
            unreachable!("redirect suggestions use the target-specific builder")
        }
        SuggestAction::Deny => BashRuleAction::Deny {
            value: SUGGESTED_DENY_REASON.into(),
        },
    }
}

// ===== rules replay =====

/// One recorded Bash command whose recomputed decision differs from what was logged.
#[derive(Debug, Serialize, PartialEq, Eq)]
struct ReplayRow {
    command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    permission_mode: Option<PermissionMode>,
    recorded: PreToolResult,
    computed: PreToolResult,
    #[serde(flatten)]
    attribution: Option<DenyAttribution>,
    count: u64,
    /// `lost-allow` (regression), `newly-allowed` (intended improvement), or `changed`.
    classification: &'static str,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct DenyAttribution {
    rule: String,
    reason: String,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct ReplayReport {
    /// Only the commands whose decision changed; unchanged commands are omitted.
    divergences: Vec<ReplayRow>,
    /// Previously-Allowed events that the candidate no longer auto-allows (the regression gate).
    lost_allow_count: u64,
    /// Events the candidate now auto-allows that previously prompted/denied (the migration goal).
    newly_allowed_count: u64,
    /// Total recorded command events evaluated (after any `--result` filter).
    total_evaluated: u64,
    /// Hash of the rule set whose recorded decisions were replayed (`None` under `--all-rules`).
    replayed_rules_hash: Option<String>,
    /// Records excluded because they came from a different rule set.
    skipped_other_rules: u64,
    /// Records excluded because they have no recorded rule hash.
    skipped_no_hash: u64,
    /// Historical records excluded because redirect policy cannot reproduce an unknown cwd.
    skipped_no_cwd: u64,
}

async fn replay(opts: ReplayOptions) -> miette::Result<()> {
    let config = load_user_config_from(opts.config.as_deref()).await?;
    let engine = BashRuleEngine::from_config(config)?;
    let filter = TimeRangeFilter::new(
        opts.start_time,
        opts.end_time,
        crate::cost_report::parse_timezone(&opts.timezone)?,
    )?;
    let (hash_filter, replayed_hash) = resolve_hash_filter(opts.all_rules, opts.rules_hash).await?;
    let CwdAggregation { rows, skipped } = aggregate_with_cwd(
        opts.dir,
        &filter,
        Selection::Report {
            tool: Some("Bash"),
            result: None,
        },
        &hash_filter,
    )
    .await?;
    let report = build_replay_report(&rows, &engine, opts.result, replayed_hash, skipped);

    if opts.json {
        let rendered = serde_json::to_string_pretty(&report)
            .into_diagnostic()
            .wrap_err("Failed to serialize replay report")?;
        println!("{rendered}");
    } else {
        print_replay(&report);
    }

    // The migration gate fails regressions and runs whose in-scope history all lacks cwd.
    if let Some(failure) = replay_failure(&report) {
        if opts.json
            && let Some(message) = replay_failure_message(&report)
        {
            eprintln!("{message}");
        }
        std::process::exit(failure.exit_code());
    }
    Ok(())
}

/// Pure core of `replay`: recompute each recorded Bash command through the candidate engine and
/// classify the divergences. Each row carries the cwd it ran under so commands normalize exactly as
/// the hook did; historical rows from before cwd logging are excluded because their path policy
/// cannot be reproduced safely.
fn build_replay_report(
    rows: &[ReportRow],
    engine: &BashRuleEngine,
    result_filter: Option<PreToolResult>,
    replayed_rules_hash: Option<String>,
    skipped: HashSkipStats,
) -> ReplayReport {
    let mut divergences = Vec::new();
    let mut lost_allow_count = 0;
    let mut newly_allowed_count = 0;
    let mut total_evaluated = 0;
    let mut skipped_no_cwd = 0;

    for row in rows {
        if result_filter.is_some_and(|filter| filter != row.result) {
            continue;
        }
        let Some(command) = row.bash_command() else {
            continue;
        };
        if row.cwd.is_empty() {
            skipped_no_cwd += row.count;
            continue;
        }
        total_evaluated += row.count;

        let context = EvaluationContext::new(&row.cwd, row.permission_mode.clone());
        let result = engine
            .evaluate_sync(command, &context, EvaluationPurpose::Decision)
            .rule_result();
        let computed = classify_result(&result);
        if computed == row.result {
            continue;
        }

        let classification = if row.result == PreToolResult::Allow {
            lost_allow_count += row.count;
            "lost-allow"
        } else if computed == PreToolResult::Allow {
            newly_allowed_count += row.count;
            "newly-allowed"
        } else {
            "changed"
        };

        let attribution = match result {
            RuleResult::Denied { rule_name, reason } => Some(DenyAttribution {
                rule: rule_name,
                reason,
            }),
            _ => None,
        };
        divergences.push(ReplayRow {
            command: command.to_string(),
            permission_mode: row.permission_mode.clone(),
            recorded: row.result,
            computed,
            attribution,
            count: row.count,
            classification,
        });
    }

    ReplayReport {
        divergences,
        lost_allow_count,
        newly_allowed_count,
        total_evaluated,
        replayed_rules_hash,
        skipped_other_rules: skipped.other_rules,
        skipped_no_hash: skipped.no_hash,
        skipped_no_cwd,
    }
}

/// Maps an engine decision to the same `PreToolResult` the hook would log: a bash `NoMatch` becomes
/// `Ask` (the hook prompts), and `ArgumentFiltered` becomes `Modify`.
fn classify_result(result: &RuleResult) -> PreToolResult {
    match result {
        RuleResult::Allowed { .. } => PreToolResult::Allow,
        RuleResult::Denied { .. } => PreToolResult::Deny,
        RuleResult::Modified { .. } | RuleResult::ArgumentFiltered { .. } => PreToolResult::Modify,
        RuleResult::Asked { .. } | RuleResult::NoMatch => PreToolResult::Ask,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayFailure {
    LostAllow,
    NoReproducibleCwd,
}

impl ReplayFailure {
    fn exit_code(self) -> i32 {
        match self {
            Self::LostAllow => 1,
            Self::NoReproducibleCwd => 2,
        }
    }
}

fn replay_failure(report: &ReplayReport) -> Option<ReplayFailure> {
    if report.total_evaluated == 0 && report.skipped_no_cwd > 0 {
        Some(ReplayFailure::NoReproducibleCwd)
    } else if report.lost_allow_count > 0 {
        Some(ReplayFailure::LostAllow)
    } else {
        None
    }
}

fn replay_failure_message(report: &ReplayReport) -> Option<&'static str> {
    match replay_failure(report) {
        Some(ReplayFailure::NoReproducibleCwd) => {
            Some("Replay cannot verify the candidate: every in-scope historical record lacks cwd")
        }
        Some(ReplayFailure::LostAllow) | None => None,
    }
}

fn print_replay(report: &ReplayReport) {
    let skipped = HashSkipStats {
        other_rules: report.skipped_other_rules,
        no_hash: report.skipped_no_hash,
    };
    println!(
        "{}",
        rules_scope_note(&report.replayed_rules_hash, &skipped)
    );
    println!(
        "Replayed {} recorded Bash command(s) against the candidate config.",
        report.total_evaluated
    );
    if report.skipped_no_cwd > 0 {
        println!(
            "  Skipped historical records without cwd: {}",
            report.skipped_no_cwd
        );
    }
    println!(
        "  Lost auto-approval (regression): {}",
        report.lost_allow_count
    );
    println!(
        "  Newly auto-allowed (improvement): {}",
        report.newly_allowed_count
    );

    if report.divergences.is_empty() {
        println!("\nNo decisions changed.");
    } else {
        println!();
        for row in &report.divergences {
            println!("{}", replay_divergence_label(row));
        }
    }

    match replay_failure(report) {
        Some(ReplayFailure::NoReproducibleCwd) => {
            println!("\nFAIL: replay evaluated no records with a reproducible cwd.")
        }
        Some(ReplayFailure::LostAllow) => println!(
            "\nFAIL: {} previously-auto-approved command(s) would now prompt or be denied.",
            report.lost_allow_count
        ),
        None => {}
    }
}

fn replay_divergence_label(row: &ReplayRow) -> String {
    let mut label = format!(
        "  [{}] {} → {} (×{}): {}",
        row.classification,
        row.recorded.as_str(),
        row.computed.as_str(),
        row.count,
        replay_command_label(&row.command, row.permission_mode.as_ref())
    );
    if let Some(DenyAttribution { rule, reason }) = &row.attribution {
        label.push_str(&format!("\n    {rule}: {reason}"));
    }
    label
}

fn replay_command_label(command: &str, permission_mode: Option<&PermissionMode>) -> String {
    match permission_mode {
        Some(mode) => format!("{command} [mode={}]", mode.to_string().escape_debug()),
        None => command.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, slice::from_ref};

    use serde_json::{Value, json};

    use super::*;
    use crate::test_helpers::{
        PATH_ALIAS_COMMAND, SUBAGENT_EXECUTION_RULES, deny_redirect_rule,
        directional_redirect_rule as directional_redirect, redirect_rule as redirect,
        setup_isolated_xdg_config, with_saturated_blocking_pool,
    };

    fn config_with_bash(rules: Vec<BashRule>) -> UserConfig {
        UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: Some(rules),
            tool_rules: None,
        }
    }

    fn shadowed_rule_names(config: &UserConfig) -> Vec<String> {
        build_lint_report(config, true)
            .unwrap()
            .warnings
            .into_iter()
            .filter(|warning| warning.kind == "shadowed")
            .map(|warning| warning.rule_name)
            .collect()
    }

    fn engine_with_bash(rules: Vec<BashRule>) -> BashRuleEngine {
        BashRuleEngine::from_config(config_with_bash(rules)).unwrap()
    }

    fn empty_engine() -> BashRuleEngine {
        engine_with_bash(Vec::new())
    }

    fn evaluation_result(
        engine: &BashRuleEngine,
        command: &str,
        cwd: &str,
        mode: Option<PermissionMode>,
    ) -> RuleResult {
        let context = EvaluationContext::new(cwd, mode);
        engine
            .evaluate_sync(command, &context, EvaluationPurpose::Decision)
            .rule_result()
    }

    fn allow(name: &str, pattern: &str) -> BashRule {
        BashRule {
            name: name.to_string(),
            pattern: pattern.to_string(),
            modes: None,
            action: BashRuleAction::Allow,
        }
    }

    fn modify(name: &str, pattern: &str, value: &str) -> BashRule {
        BashRule {
            name: name.to_string(),
            pattern: pattern.to_string(),
            modes: None,
            action: BashRuleAction::Modify {
                value: value.to_string(),
            },
        }
    }

    fn filter(name: &str, pattern: &str, remove: &str, reason: Option<&str>) -> BashRule {
        BashRule {
            name: name.to_string(),
            pattern: pattern.to_string(),
            modes: None,
            action: BashRuleAction::ArgumentFilter {
                remove: Some(vec![remove.to_string()]),
                add: None,
                replace: None,
                reason: reason.map(str::to_string),
            },
        }
    }

    fn deny(name: &str, pattern: &str, value: &str) -> BashRule {
        BashRule {
            name: name.to_string(),
            pattern: pattern.to_string(),
            modes: None,
            action: BashRuleAction::Deny {
                value: value.to_string(),
            },
        }
    }

    fn ask(name: &str, pattern: &str) -> BashRule {
        BashRule {
            name: name.to_string(),
            pattern: pattern.to_string(),
            modes: None,
            action: BashRuleAction::Ask,
        }
    }

    fn tool_rule(name: &str, tool: &str) -> ToolRule {
        ToolRule {
            name: name.to_string(),
            tool: tool.to_string(),
            modes: None,
            allow_local: false,
            field: None,
            pattern: None,
            conditions: Vec::new(),
            action: ToolRuleAction::Allow,
        }
    }

    fn suggest_options(dir: PathBuf) -> SuggestOptions {
        SuggestOptions {
            dir: Some(dir),
            start_time: None,
            end_time: None,
            timezone: "utc".to_string(),
            result: None,
            limit: 10,
            min_count: 1,
            match_mode: MatchMode::Exact,
            action: None,
            // A fixture may install a new policy after recording the default config hash.
            all_rules: true,
            rules_hash: None,
            json: true,
        }
    }

    #[test]
    fn reports_invalid_regex_as_error() {
        let config = config_with_bash(vec![allow("bad", "[invalid(")]);
        let report = build_lint_report(&config, false).unwrap();
        assert_eq!(report.ignored_count, 1);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].kind, "invalid-regex");
        assert_eq!(report.errors[0].rule_kind, "bash");
    }

    #[test]
    fn reports_undefined_fragment_as_error() {
        let config = config_with_bash(vec![allow("frag", "^{{nope}}")]);
        let report = build_lint_report(&config, false).unwrap();
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].kind, "undefined-fragment");
    }

    #[test]
    fn reports_tool_rule_missing_field_pattern() {
        let mut rule = tool_rule("half", "Read");
        rule.field = Some("path".to_string());
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: None,
            tool_rules: Some(vec![rule]),
        };
        let report = build_lint_report(&config, false).unwrap();
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].rule_kind, "tool");
        assert_eq!(report.errors[0].kind, "missing-field-or-pattern");
    }

    #[test]
    fn reports_invalid_condition_regex_and_drops_the_rule() {
        let mut rule = tool_rule("condition-regex", "subagent");
        rule.conditions = vec![
            ToolRuleCondition::Absent {
                field: "action".to_string(),
            },
            ToolRuleCondition::Matches {
                field: "agent".to_string(),
                pattern: "[invalid(".to_string(),
            },
        ];
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: None,
            tool_rules: Some(vec![rule]),
        };

        let report = build_lint_report(&config, false).unwrap();
        assert_eq!(report.ignored_count, 1);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].rule_kind, "tool");
        assert_eq!(report.errors[0].rule_name, "condition-regex");
        assert_eq!(report.errors[0].pattern, "[invalid(");
        assert_eq!(report.errors[0].kind, "invalid-regex");
        assert!(report.errors[0].message.contains("field 'agent'"));
    }

    #[test]
    fn valid_ordered_condition_policy_has_no_lint_errors() {
        let config: UserConfig = toml::from_str(SUBAGENT_EXECUTION_RULES).unwrap();

        let report = build_lint_report(&config, false).unwrap();
        assert_eq!(report.ignored_count, 0);
        assert!(report.errors.is_empty());
    }

    #[test]
    fn clean_config_has_no_errors() {
        let mut plan = allow("plan-pwd", r"^pwd$");
        plan.modes = Some(BTreeSet::from([PermissionMode::Plan]));
        let config = config_with_bash(vec![
            allow("ls", r"^ls($|\s)"),
            plan,
            redirect("dev-null", r"^/dev/null$", false),
        ]);

        let report = build_lint_report(&config, true).unwrap();
        assert_eq!(report.ignored_count, 0);
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty());
    }

    #[test]
    fn strict_warns_for_every_command_allow_without_redirect_policy() {
        let mut plan = allow("plan-ls", r"^ls");
        plan.modes = Some(BTreeSet::from([PermissionMode::Plan]));
        let mut default = allow("default-pwd", r"^pwd");
        default.modes = Some(BTreeSet::from([PermissionMode::Default]));
        let report = build_lint_report(&config_with_bash(vec![plan, default]), true).unwrap();

        let names = report
            .warnings
            .iter()
            .filter(|warning| warning.kind == "missing-redirect-policy")
            .map(|warning| warning.rule_name.as_str())
            .collect::<BTreeSet<_>>();
        assert_eq!(names, BTreeSet::from(["default-pwd", "plan-ls"]));
    }

    #[test]
    fn strict_warns_when_redirect_policy_modes_do_not_overlap() {
        let mut command = allow("review-ls", r"^ls");
        command.modes = Some(BTreeSet::from(["review".parse().unwrap()]));
        for (name, missing) in [("Review", true), ("review", false)] {
            let mut redirect = redirect("review-redirect", r"^out$", true);
            redirect.modes = Some(BTreeSet::from([name.parse().unwrap()]));
            let report =
                build_lint_report(&config_with_bash(vec![command.clone(), redirect]), true)
                    .unwrap();
            assert!(report.errors.is_empty());
            assert_eq!(
                report
                    .warnings
                    .iter()
                    .any(|warning| warning.kind == "missing-redirect-policy"),
                missing
            );
        }
    }

    #[test]
    fn strict_flags_over_broad_allow() {
        let config = config_with_bash(vec![allow("any", ".*")]);
        let report = build_lint_report(&config, true).unwrap();
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.kind == "over-broad-allow")
        );
        // Over-broad is a warning, not a dropped rule.
        assert_eq!(report.ignored_count, 0);
    }

    #[test]
    fn strict_describes_broad_redirect_authority() {
        let config = config_with_bash(vec![
            redirect("all-targets", ".*", false),
            redirect("all-project-targets", ".*", true),
        ]);
        let report = build_lint_report(&config, true).unwrap();

        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.kind == "over-broad-redirect")
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|warning| warning.kind == "broad-local-redirect")
        );
    }

    #[test]
    fn strict_flags_shadowed_rule() {
        // `^ls` matches everything `^ls -la` does, so the later, more specific rule is unreachable.
        let config = config_with_bash(vec![
            allow("broad-ls", r"^ls"),
            allow("specific-ls", r"^ls -la$"),
        ]);
        let report = build_lint_report(&config, true).unwrap();
        let shadowed: Vec<_> = report
            .warnings
            .iter()
            .filter(|warning| warning.kind == "shadowed")
            .collect();
        assert_eq!(shadowed.len(), 1, "warnings: {:?}", report.warnings);
        assert_eq!(shadowed[0].rule_name, "specific-ls");
    }

    #[test]
    fn strict_shadow_warnings_respect_rule_domains_and_locality() {
        let deny_file =
            |name, direction| deny_redirect_rule(name, r"^out/file$", "blocked", direction);
        for (label, config) in [
            (
                "separate domains",
                config_with_bash(vec![
                    allow("allow-command", r"^echo"),
                    redirect("allow-local-redirect", r"^echo", true),
                    redirect("allow-external-redirect", r"^echo-out$", false),
                ]),
            ),
            (
                "disjoint directions",
                config_with_bash(vec![
                    directional_redirect("allow-input", r"^out", false, RedirectDirection::Input),
                    redirect("allow-output", r"^out/file$", false),
                ]),
            ),
            (
                "partial locality",
                config_with_bash(vec![
                    redirect("allow-local", r"^out", true),
                    deny_file("deny-output", RedirectDirection::Output),
                ]),
            ),
            (
                "partial direction",
                config_with_bash(vec![
                    directional_redirect("allow-input", r"^out", false, RedirectDirection::Input),
                    deny_file("deny-both", RedirectDirection::Both),
                ]),
            ),
        ] {
            assert_eq!(
                shadowed_rule_names(&config),
                Vec::<String>::new(),
                "{label}"
            );
        }

        for (label, config, expected) in [
            (
                "unrestricted before local",
                config_with_bash(vec![
                    redirect("all-outputs", r"^out", false),
                    redirect("local-output", r"^out/file$", true),
                ]),
                "local-output",
            ),
            (
                "deny both before allow output",
                config_with_bash(vec![
                    deny_redirect_rule("deny-all", r"^out", "blocked", RedirectDirection::Both),
                    redirect("allow-output", r"^out/file$", false),
                ]),
                "allow-output",
            ),
            (
                "allow both before deny input",
                config_with_bash(vec![
                    directional_redirect("allow-all", r"^out", false, RedirectDirection::Both),
                    deny_file("deny-input", RedirectDirection::Input),
                ]),
                "deny-input",
            ),
        ] {
            assert_eq!(shadowed_rule_names(&config), [expected], "{label}");
        }
    }

    #[test]
    fn strict_shadow_warnings_require_overlapping_mode_eligibility() {
        let mut plan = allow("review-broad", r"^ls");
        plan.modes = Some(BTreeSet::from(["review".parse().unwrap()]));
        let mut default = allow("case-distinct-specific", r"^ls -la$");
        default.modes = Some(BTreeSet::from(["Review".parse().unwrap()]));
        let mut disabled = allow("disabled", r"^ls -la$");
        disabled.modes = Some(BTreeSet::new());
        let mut same_mode = allow("review-specific", r"^ls -la$");
        same_mode.modes = Some(BTreeSet::from(["review".parse().unwrap()]));

        let disjoint = build_lint_report(
            &config_with_bash(vec![plan.clone(), default, disabled]),
            true,
        )
        .unwrap();
        assert!(
            disjoint
                .warnings
                .iter()
                .all(|warning| warning.kind != "shadowed")
        );

        let overlapping =
            build_lint_report(&config_with_bash(vec![plan, same_mode]), true).unwrap();
        assert!(
            overlapping
                .warnings
                .iter()
                .any(|warning| warning.kind == "shadowed")
        );
    }

    #[test]
    fn strict_warns_when_bash_or_tool_modes_are_empty() {
        let mut bash = allow("disabled-bash", r"^ls");
        bash.modes = Some(BTreeSet::new());
        let mut tool = tool_rule("disabled-tool", "Read");
        tool.modes = Some(BTreeSet::new());
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: Some(vec![bash]),
            tool_rules: Some(vec![tool]),
        };

        let report = build_lint_report(&config, true).unwrap();
        let disabled: Vec<_> = report
            .warnings
            .iter()
            .filter(|warning| warning.kind == "empty-modes")
            .collect();
        assert_eq!(disabled.len(), 2, "warnings: {:?}", report.warnings);
        assert_eq!(disabled[0].rule_kind, "bash");
        assert_eq!(disabled[1].rule_kind, "tool");
    }

    #[test]
    fn non_strict_emits_no_warnings() {
        let config = config_with_bash(vec![allow("any", ".*")]);
        let report = build_lint_report(&config, false).unwrap();
        assert!(report.warnings.is_empty());
    }

    // ===== list-fragments / schema / starter =====

    #[test]
    fn fragment_rows_mark_default_and_user_sources() {
        let mut user = HashMap::new();
        user.insert("safe_chars".to_string(), "[a-z]".to_string()); // overrides a default
        user.insert("my_custom".to_string(), "xyz".to_string()); // user-only
        let rows = fragment_rows(Some(&user));

        let find = |name: &str| rows.iter().find(|row| row.name == name).unwrap();
        assert_eq!(find("safe_chars").source, "user");
        assert_eq!(find("safe_chars").value, "[a-z]");
        assert_eq!(find("my_custom").source, "user");
        assert_eq!(find("identifier").source, "default");
    }

    #[test]
    fn schema_round_trips_through_user_config() {
        let config = toml::from_str::<UserConfig>(SCHEMA_TOML).expect("schema TOML must parse");
        let report = build_lint_report(&config, true).unwrap();

        assert!(config.bash_path_aliases_deny_unconfigured);
        assert!(report.errors.is_empty());
        assert!(
            report.warnings.is_empty(),
            "warnings: {:?}",
            report.warnings
        );
    }

    #[test]
    fn starter_rules_round_trip_through_toml() {
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: Some(starter_rules()),
            tool_rules: None,
        };
        let toml = toml::to_string_pretty(&config).unwrap();
        let parsed: UserConfig = toml::from_str(&toml).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn starter_pack_auto_allows_the_north_star_command() {
        use crate::hooks::bash_rules::RuleResult;

        const NORTH_STAR: &str = r#"echo "===== Is there a lib.rs? =====" && ls crates/moriarty/src/lib.rs 2>/dev/null && echo "FOUND lib.rs" || echo "NO lib.rs (binary only via main.rs)"; echo; echo "===== Cargo.toml deps =====" && cat crates/moriarty/Cargo.toml; echo; cat Cargo.toml 2>/dev/null | head -60"#;

        let cwd = tempfile::tempdir().unwrap();
        let rules = starter_rules();
        assert!(
            rules[..STARTER_COMMANDS.len()]
                .iter()
                .all(|rule| matches!(rule.action, BashRuleAction::Allow))
        );
        assert!(rules[STARTER_COMMANDS.len()..].iter().all(|rule| matches!(
            rule.action,
            BashRuleAction::AllowRedirect {
                allow_local: false,
                ..
            }
        )));
        assert!(matches!(
            rules.last().unwrap().action,
            BashRuleAction::AllowRedirect {
                direction: RedirectDirection::Input,
                ..
            }
        ));
        let engine = engine_with_bash(rules);
        assert!(
            matches!(
                evaluation_result(&engine, NORTH_STAR, cwd.path().to_str().unwrap(), None),
                RuleResult::Allowed { .. }
            ),
            "starter pack should auto-allow the north-star command"
        );
        for cwd in [cwd.path().to_str().unwrap(), "/", "/dev"] {
            assert!(
                matches!(
                    evaluation_result(&engine, "echo >/dev/null", cwd, None),
                    RuleResult::Allowed { .. }
                ),
                "starter /dev/null rule should be independent of cwd {cwd:?}"
            );
        }
        for command in ["ls 2>&1", "echo >&2", "echo >&-", "cat <&0"] {
            assert!(matches!(
                evaluation_result(&engine, command, cwd.path().to_str().unwrap(), None),
                RuleResult::Allowed { .. }
            ));
        }
    }

    // ===== suggest =====

    fn bash_row(command: &str, count: u64, result: PreToolResult) -> ReportRow {
        bash_row_in(command, count, result, "/")
    }

    fn bash_row_in(command: &str, count: u64, result: PreToolResult, cwd: &str) -> ReportRow {
        bash_row_mode(command, count, result, cwd, None)
    }

    fn tool_row(tool: &str, arguments: Value, count: u64) -> ReportRow {
        ReportRow {
            tool_name: tool.into(),
            arguments,
            ..bash_row("", count, PreToolResult::Ask)
        }
    }

    fn log_line(mut fields: Value) -> String {
        fields["message"] = json!("PreToolUse hook completed");
        json!({"timestamp":"2026-06-10T01:00:00Z","fields":fields}).to_string()
    }

    async fn logged_suggest(rows: &[ReportRow]) -> (tempfile::TempDir, SuggestOptions) {
        let dir = setup_isolated_xdg_config();
        let hash = UserConfig::default().effective_hash();
        let lines = rows.iter().flat_map(|r| {
            let line = log_line(json!({"tool_name":r.tool_name,"tool_args":r.arguments.to_string(),
                "result":r.result,"cwd":r.cwd,"permission_mode":r.permission_mode,"rules_hash":hash}));
            std::iter::repeat_n(line, r.count.try_into().unwrap())
        }).collect::<Vec<_>>();
        tokio::fs::write(dir.path().join("hooks.log"), lines.join("\n"))
            .await
            .unwrap();
        let opts = suggest_options(dir.path().into());
        (dir, opts)
    }

    fn local_reader(modes: Option<BTreeSet<PermissionMode>>) -> ToolRule {
        ToolRule {
            allow_local: true,
            modes,
            ..tool_rule("local", "Read")
        }
    }

    async fn install_policy(dir: &Path, policy: &str) {
        let config = dir.join("moriarty");
        tokio::fs::create_dir_all(&config).await.unwrap();
        tokio::fs::write(config.join("tool_rules.toml"), policy)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn suggest_only_loadable_literal_tool_conditions() {
        let input = json!({"file_path":"../raw/path","a.b":[3, {"strict":true}]});
        let rows = [
            ("", json!({"n":1})),
            ("*", json!({"n":1})),
            ("Read", json!("bad")),
            ("Read", json!({})),
            ("Read", json!({"n":{"x":null},"ok":true})),
            ("Read", input.clone()),
            ("mcp__x__read", input.clone()),
        ]
        .map(|(tool, args)| tool_row(tool, args, 2));
        let (_dir, mut opts) = logged_suggest(&rows).await;
        for mode in [MatchMode::Prefix, MatchMode::Fuzzy] {
            opts.match_mode = mode;
            let (suggestions, _) = collect_suggestions(&opts).await.unwrap();
            assert_eq!(suggestions.len(), 2);
            for (s, tool) in suggestions.iter().zip(["Read", "mcp__x__read"]) {
                let Suggestion::Tool { rule, .. } = s else {
                    panic!("expected tool")
                };
                let identity = serde_json::to_string(&(tool, &input)).unwrap();
                assert_eq!(rule.tool, tool);
                assert_eq!(
                    rule.name,
                    format!("suggested-tool-{}", short_hash(&identity))
                );
                assert_eq!(
                    serde_json::to_value(&rule.conditions).unwrap(),
                    json!([
                        {"field":"a.b","type":"Equals","value":[3,{"strict":true}]},
                        {"field":"file_path","type":"Equals","value":"../raw/path"}
                    ])
                );
            }
        }
    }

    #[tokio::test]
    async fn tool_policy_filters_each_cwd_and_mode_before_grouping() {
        let local = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let rule = local_reader(Some(BTreeSet::from([PermissionMode::Plan])));
        let engine = ToolRuleEngine::from_config(vec![rule], None);
        let row = |dir: &Path, mode, count| ReportRow {
            cwd: dir.display().to_string(),
            permission_mode: mode,
            ..tool_row("Read", json!({"file_path":local.path().join("x")}), count)
        };
        let plan = Some(PermissionMode::Plan);
        let review = PermissionMode::try_from("review-only".to_owned()).unwrap();
        let rows = [
            row(local.path(), plan.clone(), 3),
            row(local.path(), Some(review.clone()), 2),
            row(other.path(), plan, 3),
            row(other.path(), None, 3),
        ];
        let (covered, _) = build_tool_suggestions(&rows[..1], ToolRuleAction::Ask, 0, &engine)
            .await
            .unwrap();
        assert!(covered.is_empty());

        for (n, count, modes) in [
            (2, 2, Some(BTreeSet::from([review.clone()]))),
            (3, 5, Some(BTreeSet::from([review, PermissionMode::Plan]))),
            (4, 8, None),
        ] {
            let (found, skipped) =
                build_tool_suggestions(&rows[..n], ToolRuleAction::Ask, 2, &engine)
                    .await
                    .unwrap();
            assert_eq!(skipped, 0);
            assert!(
                matches!(&found[..], [Suggestion::Tool {rule, count:c}] if *c == count && rule.modes == modes)
            );
        }
    }

    async fn logged_local_reader(rows: &[ReportRow]) -> (tempfile::TempDir, SuggestOptions) {
        let (dir, opts) = logged_suggest(rows).await;
        let config = UserConfig {
            tool_rules: Some(vec![local_reader(None)]),
            ..Default::default()
        };
        install_policy(dir.path(), &toml::to_string(&config).unwrap()).await;
        (dir, opts)
    }

    #[tokio::test]
    async fn tool_suggest_deleted_worktree_only_excludes_rows_needing_locality() {
        let deleted = tempfile::tempdir().unwrap();
        let cwd = deleted.path().display().to_string();
        drop(deleted);
        let mut rows = [
            tool_row("Read", json!({"file_path":"x"}), 3),
            tool_row("Other", json!({"n":2}), 2),
        ];
        for row in &mut rows {
            row.cwd.clone_from(&cwd);
        }
        let (_dir, opts) = logged_local_reader(&rows).await;
        let (found, scope) = collect_suggestions(&opts).await.unwrap();
        assert!(matches!(&found[..], [Suggestion::Tool { rule, count:2 }] if rule.tool=="Other"));
        assert!(
            scope.contains("Skipped 3 historical record(s) whose recorded cwd was unavailable"),
            "{scope}"
        );
        assert!(!scope.contains("without a recorded cwd"));
    }

    #[tokio::test]
    async fn unloadable_tool_skips_locality_and_preserves_valid_output() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let invalid = ReportRow {
            cwd: file.path().join("child").display().to_string(),
            ..tool_row("Read", json!({"path":"x","options":{"flag":null}}), 3)
        };
        let valid = tool_row("Inspect", json!({"n":2}), 2);
        let (_dir, mut opts) = logged_local_reader(&[invalid, valid]).await;

        let (out, scope) = suggestion_output(&opts).await.unwrap();
        assert!(!scope.contains("unavailable for tool locality checks"));
        let [entry]: [Value; 1] = serde_json::from_str(&out).unwrap();
        assert_eq!(entry["rule"]["tool"], "Inspect");
        opts.json = false;
        let (out, _) = suggestion_output(&opts).await.unwrap();
        let config: UserConfig = toml::from_str(&out).unwrap();
        assert_eq!(
            serde_json::to_value(config.tool_rules).unwrap(),
            json!([entry["rule"]])
        );
    }

    #[tokio::test]
    async fn tool_suggest_propagates_non_directory_cwd_error() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cwd = file.path().join("child");
        assert_eq!(
            cwd.canonicalize().unwrap_err().kind(),
            std::io::ErrorKind::NotADirectory
        );
        let row = ReportRow {
            cwd: cwd.display().to_string(),
            ..tool_row("Read", json!({"path":"x"}), 3)
        };
        let (_dir, opts) = logged_local_reader(&[row]).await;
        let err = collect_suggestions(&opts).await.unwrap_err();
        assert!(
            err.downcast_ref::<LocalCwdError>()
                .is_some_and(|cwd| !cwd.is_not_found())
        );
    }

    #[test]
    fn tool_suggest_propagates_locality_timeout() {
        let mut engine = ToolRuleEngine::from_config(vec![local_reader(None)], None);
        engine.force_locality_timeout();
        let rows = [tool_row("Read", json!({"path":"x"}), 2)];
        let error = with_saturated_blocking_pool(build_tool_suggestions(
            &rows,
            ToolRuleAction::Ask,
            1,
            &engine,
        ))
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    #[tokio::test]
    async fn shared_limit_skips_unloadable_tool_candidates() {
        let raw = format!("{{\"n\":{}1{}}}", "[".repeat(84), "]".repeat(84));
        let deep: Value = serde_json::from_str(&raw).unwrap();
        let invalid = tool_candidate("Deep", deep.as_object().unwrap(), ToolRuleAction::Ask);
        let config = UserConfig {
            tool_rules: Some(vec![invalid]),
            ..Default::default()
        };
        let rendered = toml::to_string_pretty(&config).expect("fixture must render");
        assert!(
            toml::from_str::<UserConfig>(&rendered).is_err(),
            "fixture must exceed the config reader's capabilities"
        );

        let input = json!({"n":[3, {"flag":true}]});
        let (_dir, mut opts) = logged_suggest(&[
            tool_row("Deep", deep, 4),
            bash_row("ls", 2, PreToolResult::Ask),
            tool_row("Inspect", input.clone(), 3),
        ])
        .await;
        opts.limit = 1;
        let (json_out, _) = suggestion_output(&opts).await.unwrap();
        let [entry]: [Value; 1] = serde_json::from_str(&json_out).unwrap();
        assert_eq!(entry["count"], 3);
        assert_eq!(entry["rule"]["tool"], "Inspect");
        assert_eq!(
            entry["rule"]["conditions"],
            json!([{"type":"Equals","field":"n","value":input["n"]}])
        );

        opts.json = false;
        let (out, _) = suggestion_output(&opts).await.unwrap();
        let cfg: UserConfig = toml::from_str(&out).unwrap();
        assert!(cfg.bash_rules.is_none());
        assert_eq!(
            serde_json::to_value(cfg.tool_rules.unwrap()).unwrap(),
            json!([entry["rule"]])
        );
    }

    fn inspect_suggestion_name() -> String {
        format!(
            "suggested-tool-{}",
            short_hash(r#"["Inspect",{"a":1,"b":false}]"#)
        )
    }

    async fn mixed_suggest_log() -> (tempfile::TempDir, SuggestOptions) {
        let (dir, mut opts) = logged_suggest(&[
            tool_row("Inspect", json!({"a":2}), 2),
            tool_row("Other", json!({"a":1}), 2),
            tool_row("BelowThreshold", json!({"n":3}), 1),
            bash_row("tail", 2, PreToolResult::Ask),
            bash_row("head", 2, PreToolResult::Ask),
        ])
        .await;
        let lines = [
            (r#"{"b":false,"a":1}"#, "passthrough", "plan"),
            (r#"{"a":1,"b":false}"#, "ask", "review-only"),
        ]
        .map(|(args, result, mode)| {
            log_line(
                json!({"tool_name":"Inspect","tool_args":args,"result":result,
            "permission_mode":mode,"cwd":"/","rules_hash":UserConfig::default().effective_hash()}),
            )
        });
        tokio::fs::write(dir.path().join("hooks.log.1"), lines.join("\n"))
            .await
            .unwrap();
        opts.min_count = 2;
        opts.all_rules = false;
        (dir, opts)
    }

    #[tokio::test]
    async fn mixed_json_preserves_shape_and_tie_order() {
        let (_dir, opts) = mixed_suggest_log().await;
        let (out, _) = suggestion_output(&opts).await.unwrap();
        let rows: Vec<Value> = serde_json::from_str(&out).unwrap();
        assert_eq!(rows.len(), 5);
        for (row, cmd) in rows.iter().zip(["head", "tail"]) {
            assert_eq!(row["observed_commands"], json!([cmd]));
            assert_eq!(row.as_object().unwrap().len(), 3);
            assert!(row["rule"].get("tool").is_none());
        }
        for (row, (tool, n)) in rows[2..]
            .iter()
            .zip([("Inspect", 1), ("Inspect", 2), ("Other", 1)])
        {
            assert_eq!(row.as_object().unwrap().len(), 2);
            assert_eq!(row["count"], 2);
            assert_eq!(row["rule"]["tool"], tool);
            assert_eq!(row["rule"]["conditions"][0]["value"], n);
        }
        assert_eq!(rows[2]["rule"]["modes"], json!(["plan", "review-only"]));
        assert_eq!(rows[2]["rule"]["name"], inspect_suggestion_name());
    }

    #[tokio::test]
    async fn mixed_toml_loads_both_sections_without_the_warning() {
        let (_dir, mut opts) = mixed_suggest_log().await;
        opts.json = false;
        let (out, err) = suggestion_output(&opts).await.unwrap();
        let cfg: UserConfig = toml::from_str(&out).unwrap();
        assert_eq!(cfg.bash_rules.unwrap().len(), 2);
        assert_eq!(cfg.tool_rules.unwrap().len(), 3);
        let scope = out
            .lines()
            .find_map(|line| line.strip_prefix("# Rule set:"))
            .unwrap();
        assert!(!err.is_empty() && !err.contains(scope));
        assert!(!out.contains(err.trim_end()));
        opts.json = true;
        let (_, json_err) = suggestion_output(&opts).await.unwrap();
        assert!(json_err.contains(err.trim_end()) && json_err.contains(scope));
    }

    #[tokio::test]
    async fn redirect_mining_without_targets_emits_empty_toml() {
        let (_dir, mut opts) = mixed_suggest_log().await;
        opts.action = Some(SuggestAction::AllowRedirect);
        opts.json = false;
        let (out, err) = suggestion_output(&opts).await.unwrap();
        assert_eq!(
            toml::from_str::<UserConfig>(&out).unwrap(),
            UserConfig::default()
        );
        assert!(err.is_empty());
    }

    #[tokio::test]
    async fn explicit_passthrough_selects_only_deferred_calls() {
        let (_dir, mut opts) = mixed_suggest_log().await;
        opts.result = Some(PreToolResult::Passthrough);
        opts.min_count = 1;
        let (out, _) = suggestion_output(&opts).await.unwrap();
        let rows: Vec<Value> = serde_json::from_str(&out).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["count"], 1);
        assert_eq!(rows[0]["rule"]["modes"], json!(["plan"]));
        assert_eq!(rows[0]["rule"]["name"], inspect_suggestion_name());
    }

    #[tokio::test]
    async fn suggested_tool_actions_match_observed_fields_not_the_whole_call() {
        let input = json!({"query":{"strict":true},"limit":2});
        for (result, action, expected) in [
            (PreToolResult::Ask, None, PreToolResult::Ask),
            (PreToolResult::Deny, None, PreToolResult::Deny),
            (
                PreToolResult::Ask,
                Some(SuggestAction::Allow),
                PreToolResult::Allow,
            ),
            (
                PreToolResult::Deny,
                Some(SuggestAction::Ask),
                PreToolResult::Ask,
            ),
            (
                PreToolResult::Ask,
                Some(SuggestAction::Deny),
                PreToolResult::Deny,
            ),
        ] {
            let row = ReportRow {
                result,
                ..tool_row("Inspect", input.clone(), 2)
            };
            let (_dir, mut opts) = logged_suggest(&[row]).await;
            opts.result = Some(result);
            opts.action = action;
            let (found, _) = collect_suggestions(&opts).await.unwrap();
            let [Suggestion::Tool { rule, .. }] = found.as_slice() else {
                panic!("expected one tool")
            };
            let engine = ToolRuleEngine::from_config(vec![rule.clone()], None);
            for args in [
                &input,
                &json!({"query":{"strict":true},"limit":2,"extra":true}),
            ] {
                let decision = engine.apply_rules("Inspect", args, "/", None).await;
                assert!(matches!(
                    (decision, expected),
                    (ToolRuleResult::Allowed { .. }, PreToolResult::Allow)
                        | (ToolRuleResult::Denied { .. }, PreToolResult::Deny)
                        | (ToolRuleResult::Asked { .. }, PreToolResult::Ask)
                ));
            }
            for args in [
                json!({"query":{"strict":"true"},"limit":2}),
                json!({"query":{"strict":true}}),
            ] {
                assert_eq!(
                    engine.apply_rules("Inspect", &args, "/", None).await,
                    ToolRuleResult::NoMatch
                );
            }
        }
    }

    fn redirect_row(
        command: &str,
        count: u64,
        cwd: &str,
        mode: Option<PermissionMode>,
    ) -> ReportRow {
        bash_row_mode(command, count, PreToolResult::Ask, cwd, mode)
    }

    fn exact_ask_suggestions(rows: &[ReportRow], engine: &BashRuleEngine) -> Vec<BashSuggestion> {
        build_suggestions(rows, MatchMode::Exact, SuggestAction::Ask, 1, engine)
    }

    fn bash_row_mode(
        command: &str,
        count: u64,
        result: PreToolResult,
        cwd: &str,
        permission_mode: Option<PermissionMode>,
    ) -> ReportRow {
        ReportRow {
            tool_name: "Bash".to_string(),
            arguments: serde_json::json!({ "command": command }),
            result,
            count,
            rule: None,
            rules: Vec::new(),
            cwd: cwd.to_string(),
            permission_mode,
        }
    }

    #[test]
    fn suggest_exact_produces_fully_anchored_literal() {
        let rows = vec![bash_row("ls -la", 3, PreToolResult::Ask)];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1);
        let suggestion = &suggestions[0];
        assert_eq!(suggestion.count, 3);
        assert_eq!(suggestion.observed_commands, vec!["ls -la".to_string()]);
        assert!(suggestion.rule.name.starts_with("suggested-ls-"));
        assert!(matches!(suggestion.rule.action, BashRuleAction::Ask));

        let regex = Regex::new(&suggestion.rule.pattern).unwrap();
        assert!(regex.is_match("ls -la"));
        assert!(
            !regex.is_match("ls -la extra"),
            "exact must not match a superstring"
        );
        assert!(!regex.is_match("ls"));
    }

    #[test]
    fn suggest_prefix_anchors_on_program_token() {
        let rows = vec![bash_row("cargo build --release", 5, PreToolResult::Ask)];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Prefix,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        let regex = Regex::new(&suggestions[0].rule.pattern).unwrap();
        assert!(regex.is_match("cargo build --release"));
        assert!(regex.is_match("cargo test"));
        assert!(
            !regex.is_match("cargolike"),
            "prefix must respect a word boundary"
        );
    }

    #[test]
    fn suggestions_use_redirect_free_text_and_brush_program_metadata() {
        let rows = vec![bash_row(">report cargo build", 3, PreToolResult::Ask)];
        let exact = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );
        assert_eq!(exact[0].rule.pattern, r"^cargo build$");
        assert!(exact[0].rule.name.starts_with("suggested-cargo-"));

        let prefix = build_suggestions(
            &rows,
            MatchMode::Prefix,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );
        assert_eq!(prefix[0].rule.pattern, r"^cargo(\s|$)");

        let fuzzy = build_suggestions(
            &rows,
            MatchMode::Fuzzy,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );
        assert_eq!(fuzzy[0].rule.pattern, r"^cargo (build)(\s|$)");
    }

    #[test]
    fn empty_observed_mode_state_cannot_disable_a_suggestion() {
        assert_eq!(ObservedGroup::default().rule_modes(), None);
    }

    #[test]
    fn suggestions_union_valid_modes_and_become_unrestricted_for_mode_less_rows() {
        let known = vec![
            bash_row_mode(
                "cargo build",
                2,
                PreToolResult::Ask,
                "/",
                Some(PermissionMode::Plan),
            ),
            bash_row_mode(
                "cargo check",
                3,
                PreToolResult::Ask,
                "/",
                Some("review-only".parse().unwrap()),
            ),
        ];
        let suggestions = build_suggestions(
            &known,
            MatchMode::Prefix,
            SuggestAction::Ask,
            1,
            &empty_engine(),
        );
        assert_eq!(
            suggestions[0].rule.modes,
            Some(BTreeSet::from([
                PermissionMode::Plan,
                "review-only".parse().unwrap(),
            ]))
        );

        let mixed = vec![
            bash_row("cargo build", 1, PreToolResult::Ask),
            known[1].clone(),
        ];
        let suggestions = build_suggestions(
            &mixed,
            MatchMode::Prefix,
            SuggestAction::Ask,
            1,
            &empty_engine(),
        );
        assert_eq!(suggestions[0].rule.modes, None);
    }

    #[test]
    fn suggestion_already_allowed_filter_uses_each_rows_mode() {
        let mut plan_allow = allow("plan-head", r"^head");
        plan_allow.modes = Some(BTreeSet::from([PermissionMode::Plan]));
        let engine = engine_with_bash(vec![plan_allow]);
        let rows = vec![
            bash_row_mode(
                "head -5 Cargo.toml",
                2,
                PreToolResult::Ask,
                "/",
                Some(PermissionMode::Plan),
            ),
            bash_row_mode(
                "head -5 Cargo.toml",
                3,
                PreToolResult::Ask,
                "/",
                Some("review-only".parse().unwrap()),
            ),
        ];
        let suggestions =
            build_suggestions(&rows, MatchMode::Exact, SuggestAction::Ask, 1, &engine);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].count, 3);
        assert_eq!(
            suggestions[0].rule.modes,
            Some(BTreeSet::from(["review-only".parse().unwrap()]))
        );
    }

    #[test]
    fn bash_candidates_respect_min_count() {
        let rows = vec![
            bash_row("a", 5, PreToolResult::Ask),
            bash_row("b", 1, PreToolResult::Ask), // below min_count
            bash_row("c", 4, PreToolResult::Ask),
            bash_row("d", 3, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(
            suggestions
                .iter()
                .map(|s| s.rule.pattern.as_str())
                .collect::<Vec<_>>(),
            ["^a$", "^c$", "^d$"]
        );
    }

    #[test]
    fn default_action_follows_result() {
        assert!(matches!(
            default_action(PreToolResult::Deny),
            SuggestAction::Deny
        ));
        assert!(matches!(
            default_action(PreToolResult::Ask),
            SuggestAction::Ask
        ));
    }

    #[tokio::test]
    async fn suggest_rejects_authorizing_actions_with_nonexact_match() {
        // The guard runs before any log reading, so the (unused) dir is irrelevant.
        for action in [SuggestAction::Allow, SuggestAction::AllowRedirect] {
            for (match_mode, label) in [(MatchMode::Prefix, "prefix"), (MatchMode::Fuzzy, "fuzzy")]
            {
                let err = suggest(SuggestOptions {
                    min_count: 2,
                    match_mode,
                    action: Some(action),
                    all_rules: false,
                    json: false,
                    ..suggest_options(PathBuf::from("/tmp/moriarty-suggest-guard"))
                })
                .await
                .expect_err("authorizing non-exact match must be rejected");
                assert!(err.to_string().contains(&format!("--match {label}")));
            }
        }
    }

    #[test]
    fn suggested_rules_round_trip_through_toml() {
        let rows = vec![bash_row("git status", 3, PreToolResult::Ask)];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: Some(suggestions.iter().map(|s| s.rule.clone()).collect()),
            tool_rules: None,
        };
        let toml = toml::to_string_pretty(&config).unwrap();
        let parsed: UserConfig = toml::from_str(&toml).unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn redirect_suggestion_policy_matrix() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path().to_str().unwrap();
        let rows = vec![
            redirect_row("echo hi >/dev/null", 4, cwd, None),
            redirect_row("echo hi >/dev/null", 6, "/dev", None),
            redirect_row("echo hi 2>&1", 5, cwd, None),
            redirect_row("echo < input.txt", 4, cwd, None),
            redirect_row("echo hi > $OUT", 9, cwd, None),
            redirect_row("echo hi > safe.txt 2> $OUT", 7, cwd, None),
            redirect_row("cat x > safe.txt", 1, cwd, None),
            redirect_row("echo hi > allowed", 3, cwd, None),
            redirect_row("echo hi > mode.txt", 2, cwd, Some(PermissionMode::Plan)),
            redirect_row(
                "echo hi > mode.txt",
                3,
                cwd,
                Some("review-only".parse().unwrap()),
            ),
            redirect_row("cd /; echo hi > context.txt", 3, cwd, None),
            redirect_row("cd /; echo hi 2>&1", 4, cwd, None),
            redirect_row("echo $(date) > bailed.txt", 4, cwd, None),
        ];
        let engine = engine_with_bash(vec![
            allow("allow-echo", r"^echo($|\s)"),
            redirect("existing", r"^allowed$", true),
        ]);
        let suggestions = build_redirect_suggestions(&rows, 1, 10, &engine);
        let by_pattern: BTreeMap<_, _> = suggestions
            .iter()
            .map(|suggestion| (suggestion.rule.pattern.as_str(), suggestion))
            .collect();

        assert_eq!(
            by_pattern.len(),
            4,
            "leaves with unresolved or context-dependent endpoints and allowed targets are omitted"
        );
        for (pattern, allow_local, direction) in [
            (r"^mode\.txt$", true, RedirectDirection::Output),
            (r"^input\.txt$", true, RedirectDirection::Input),
            (r"^/dev/null$", false, RedirectDirection::Output),
            (r"^\&1$", false, RedirectDirection::Output),
        ] {
            let suggestion = by_pattern.get(pattern).unwrap();
            assert!(matches!(
                suggestion.rule.action,
                BashRuleAction::AllowRedirect {
                    allow_local: actual,
                    direction: actual_direction,
                } if actual == allow_local && actual_direction == direction
            ));
        }
        assert!(!by_pattern.contains_key(r"^safe\.txt$"));
        assert!(!by_pattern.contains_key(r"^bailed\.txt$"));
        assert_eq!(by_pattern[r"^\&1$"].count, 9);
        assert_eq!(
            by_pattern[r"^mode\.txt$"].rule.modes,
            Some(BTreeSet::from([
                PermissionMode::Plan,
                "review-only".parse().unwrap(),
            ]))
        );
    }

    #[test]
    fn redirect_suggestions_keep_input_and_output_authority_separate() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path().to_str().unwrap();
        let rows = vec![
            redirect_row("echo hi > shared", 2, cwd, None),
            redirect_row("cat < shared", 3, cwd, None),
        ];
        let engine = engine_with_bash(vec![
            allow("allow-echo", r"^echo($|\s)"),
            allow("allow-cat", r"^cat$"),
        ]);

        let suggestions = build_redirect_suggestions(&rows, 1, 10, &engine);
        assert_eq!(suggestions.len(), 2);
        assert_ne!(suggestions[0].rule.name, suggestions[1].rule.name);
        assert_eq!(
            suggestions
                .iter()
                .map(|suggestion| match &suggestion.rule.action {
                    BashRuleAction::AllowRedirect { direction, .. } => *direction,
                    other => panic!("expected redirect suggestion, got {other:?}"),
                })
                .collect::<BTreeSet<_>>(),
            BTreeSet::from([RedirectDirection::Input, RedirectDirection::Output])
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn redirect_suggestions_keep_valid_targets_after_a_runtime_resolution_failure() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path().to_str().unwrap();
        let rows = [redirect_row(
            "echo hi > partial.txt 2> /proc/self/fd/2",
            3,
            cwd,
            None,
        )];
        let engine = engine_with_bash(vec![allow("allow-echo", r"^echo($|\s)")]);

        let suggestions = build_redirect_suggestions(&rows, 1, 10, &engine);

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].rule.pattern, r"^partial\.txt$");
        assert_eq!(suggestions[0].count, 3);
        assert_eq!(
            suggestions[0].observed_commands,
            ["echo hi > partial.txt 2> /proc/self/fd/2"]
        );
        assert!(matches!(
            suggestions[0].rule.action,
            BashRuleAction::AllowRedirect {
                allow_local: true,
                ..
            }
        ));
    }

    #[test]
    fn redirect_suggestions_respect_limit() {
        let rows = [
            redirect_row("echo hi >/dev/null", 10, "/dev", None),
            redirect_row("echo hi 2>&1", 9, "/dev", None),
        ];
        let engine = engine_with_bash(vec![allow("allow-echo", r"^echo($|\s)")]);
        let selected = build_redirect_suggestions(&rows, 6, 1, &engine);

        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].rule.pattern, r"^/dev/null$");
        assert_eq!(selected[0].count, 10);
    }

    #[test]
    fn suggest_splits_compounds_into_per_leaf_suggestions() {
        // A whole-compound literal could never match the per-leaf engine, so each leaf gets its own
        // exact suggestion, and the generated pattern must actually allow that leaf when adopted.
        let rows = vec![bash_row("git status && ls -la", 3, PreToolResult::Ask)];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Allow,
            2,
            &empty_engine(),
        );

        let patterns: Vec<&str> = suggestions
            .iter()
            .map(|suggestion| suggestion.rule.pattern.as_str())
            .collect();
        assert_eq!(patterns, vec![r"^git status$", r"^ls \-la$"]);
        for suggestion in &suggestions {
            assert_eq!(suggestion.count, 3);
            assert_eq!(
                suggestion.observed_commands,
                vec!["git status && ls -la".to_string()]
            );
        }

        let rules: Vec<BashRule> = suggestions.iter().map(|s| s.rule.clone()).collect();
        let engine = engine_with_bash(rules);
        assert!(
            matches!(
                evaluation_result(&engine, "git status && ls -la", "", None),
                RuleResult::Allowed { .. }
            ),
            "adopting the suggestions must allow the observed compound"
        );
    }

    #[test]
    fn suggest_sums_counts_for_a_leaf_shared_across_compounds() {
        let rows = vec![
            bash_row("git status && cargo test", 2, PreToolResult::Ask),
            bash_row("git status", 3, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            1,
            &empty_engine(),
        );

        let git = suggestions
            .iter()
            .find(|suggestion| suggestion.rule.pattern == "^git status$")
            .expect("the shared git leaf should be suggested");
        assert_eq!(
            git.count, 5,
            "counts sum across every compound the leaf appeared in"
        );
        assert_eq!(
            git.observed_commands,
            vec![
                "git status".to_string(),
                "git status && cargo test".to_string()
            ],
            "observed commands are reported in sorted order"
        );
    }

    #[test]
    fn suggest_normalizes_leaves_with_the_recorded_cwd() {
        let rows = vec![bash_row_in(
            "cat /work/proj/src/main.rs",
            3,
            PreToolResult::Ask,
            "/work/proj",
        )];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(
            suggestions[0].rule.pattern, r"^cat src/main\.rs$",
            "the leaf is normalized exactly as the hook matched it"
        );
    }

    #[test]
    fn suggest_keeps_a_bailed_command_whole() {
        // The hook cannot analyze a command with a substitution, so suggesting per-leaf pieces would
        // be meaningless; the whole observed text is kept, exactly as before.
        let rows = vec![bash_row("echo $(date)", 4, PreToolResult::Ask)];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Exact,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1);
        assert!(suggestions[0].rule.name.starts_with("suggested-echo-"));
        assert_eq!(
            suggestions[0].rule.pattern,
            format!("^{}$", regex::escape("echo $(date)"))
        );
    }

    #[test]
    fn suggest_prefix_merges_same_program_rows() {
        let rows = vec![
            bash_row("cargo build", 2, PreToolResult::Ask),
            bash_row("cargo check --all", 3, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Prefix,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1, "one prefix rule per program");
        assert_eq!(suggestions[0].rule.pattern, r"^cargo(\s|$)");
        assert_eq!(suggestions[0].count, 5);
        assert_eq!(suggestions[0].observed_commands.len(), 2);
    }

    #[test]
    fn suggest_fuzzy_generalizes_safe_subcommands_into_an_alternation() {
        let rows = vec![
            bash_row("cargo build", 2, PreToolResult::Ask),
            bash_row("cargo build --release", 3, PreToolResult::Ask),
            bash_row("cargo check", 2, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Fuzzy,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1);
        let suggestion = &suggestions[0];
        assert_eq!(suggestion.rule.pattern, r"^cargo (build|check)(\s|$)");
        assert_eq!(suggestion.count, 7);
        assert_eq!(suggestion.observed_commands.len(), 3);

        let regex = Regex::new(&suggestion.rule.pattern).unwrap();
        assert!(regex.is_match("cargo build"));
        assert!(regex.is_match("cargo build --release"));
        assert!(regex.is_match("cargo check"));
        assert!(
            !regex.is_match("cargo publish"),
            "the alternation is closed"
        );
        assert!(
            !regex.is_match("cargo buildx"),
            "subcommand needs its own boundary"
        );
    }

    #[test]
    fn suggest_fuzzy_falls_back_to_prefix_on_non_identifier_second_token() {
        // `-la` is a flag and `src/main.rs` is a path; neither is a safe-identifier subcommand, so
        // the cluster degrades to a program prefix instead of inventing an alternation over them.
        let rows = vec![
            bash_row("ls -la", 3, PreToolResult::Ask),
            bash_row("cat src/main.rs", 2, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Fuzzy,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        let patterns: BTreeSet<_> = suggestions
            .iter()
            .map(|s| s.rule.pattern.as_str())
            .collect();
        assert_eq!(patterns, BTreeSet::from([r"^ls(\s|$)", r"^cat(\s|$)"]));
    }

    #[test]
    fn suggest_fuzzy_escapes_regex_metacharacters_in_program_names() {
        // `g++` contains regex metacharacters; the generated pattern must escape them so it
        // compiles and matches only the literal program.
        let rows = vec![
            bash_row("g++ -c main.cpp", 2, PreToolResult::Ask),
            bash_row("g++ -o out main.o", 2, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Fuzzy,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1);
        let regex = Regex::new(&suggestions[0].rule.pattern)
            .expect("escaped program must produce a valid regex");
        assert!(regex.is_match("g++ -c main.cpp"));
        assert!(
            !regex.is_match("gxx -c main.cpp"),
            "the + must match literally"
        );
    }

    #[tokio::test]
    async fn collect_suggestions_loads_alias_policy_from_real_config() {
        // A helper-only test would still pass if the production loader stopped threading alias
        // policy into splitting, so this uses both the installed config and recorded hook logs.
        let rows = [
            PATH_ALIAS_COMMAND,
            "P='/work/project'; echo $P/file",
            "Q=/work/project; rg x $Q/file",
            "Q=/work/project; echo $(pwd)",
        ]
        .map(|cmd| bash_row_in(cmd, 1, PreToolResult::Ask, "/work/project"));
        let (dir, opts) = logged_suggest(&rows).await;
        install_policy(
            dir.path(),
            "bash_path_aliases = [\"P\"]\nbash_path_aliases_deny_unconfigured = true\n",
        )
        .await;
        let (suggestions, _) = collect_suggestions(&opts).await.unwrap();
        assert_eq!(suggestions.len(), 2);
        let mut patterns = BTreeSet::new();
        for entry in suggestions {
            let Suggestion::Bash(s) = entry else {
                panic!("expected Bash")
            };
            assert!(matches!(s.rule.action, BashRuleAction::Ask));
            assert_eq!(s.count, 1);
            assert_eq!(s.observed_commands, [PATH_ALIAS_COMMAND]);
            patterns.insert(s.rule.pattern);
        }
        assert_eq!(
            patterns,
            BTreeSet::from([
                r"^head \-5$".into(),
                r"^rg needle node_modules/pkg/output\.d\.ts$".into()
            ])
        );
    }

    #[test]
    fn suggest_fuzzy_bare_program_disqualifies_the_alternation() {
        // A bare `cargo` has no second token; an alternation would stop matching it, so the cluster
        // falls back to the prefix that covers every observed shape.
        let rows = vec![
            bash_row("cargo", 2, PreToolResult::Ask),
            bash_row("cargo build", 2, PreToolResult::Ask),
        ];
        let suggestions = build_suggestions(
            &rows,
            MatchMode::Fuzzy,
            SuggestAction::Ask,
            2,
            &empty_engine(),
        );

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].rule.pattern, r"^cargo(\s|$)");
    }

    #[test]
    fn unconfigured_alias_denials_are_shared_by_replay_and_suggestions() {
        let config: UserConfig = toml::from_str(
            r#"
bash_path_aliases = ["P"]
bash_path_aliases_deny_unconfigured = true
[[bash_rules]]
name = "allow"
pattern = ".*"
action = { type = "Allow" }
"#,
        )
        .unwrap();
        let engine = BashRuleEngine::from_config(config).unwrap();
        for command in [
            "Q=/work/project; rg x $Q/file",
            "Q=/work/project; echo $(pwd)",
        ] {
            let rows = [bash_row(command, 2, PreToolResult::Allow)];
            let replay = build_replay_report(&rows, &engine, None, None, HashSkipStats::default());
            assert_eq!(replay.total_evaluated, 2);
            assert_eq!(replay.lost_allow_count, 2);
            let divergence = &replay.divergences[0];
            assert_eq!(divergence.computed, PreToolResult::Deny);
            let attribution = divergence.attribution.as_ref().unwrap();
            assert_eq!(attribution.rule, "bash_path_aliases_deny_unconfigured");
            let expected_reason =
                "Unconfigured path alias 'Q'. Supported path-alias variable names: P.";
            assert_eq!(attribution.reason, expected_reason);
            let label = replay_divergence_label(divergence);
            for expected in [
                "lost-allow",
                command,
                attribution.rule.as_str(),
                expected_reason,
            ] {
                assert!(label.contains(expected), "{label}");
            }
            let json = serde_json::to_value(&replay).unwrap();
            assert_eq!(
                json["divergences"][0],
                serde_json::json!({
                    "command": command,
                    "recorded": "allow",
                    "computed": "deny",
                    "rule": "bash_path_aliases_deny_unconfigured",
                    "reason": expected_reason,
                    "count": 2,
                    "classification": "lost-allow",
                })
            );
            let unchanged = [bash_row(command, 2, PreToolResult::Deny)];
            assert!(
                build_replay_report(&unchanged, &engine, None, None, HashSkipStats::default())
                    .divergences
                    .is_empty()
            );
            for action in [
                SuggestAction::Allow,
                SuggestAction::Ask,
                SuggestAction::Deny,
            ] {
                assert!(build_suggestions(&rows, MatchMode::Exact, action, 1, &engine).is_empty());
            }
            assert!(build_redirect_suggestions(&rows, 1, 10, &engine).is_empty());
        }
    }

    // ===== replay =====

    #[test]
    fn replay_preserves_representative_command_and_redirect_decisions() {
        let cwd = tempfile::tempdir().unwrap();
        let cwd = cwd.path().to_str().unwrap();
        let engine = engine_with_bash(vec![
            filter(
                "filter-open",
                r"^cargo doc.*--open",
                "--open",
                Some("Removed --open"),
            ),
            allow("allow-cargo-doc", r"^cargo doc($|\s)"),
            deny("deny-rm", r"^rm", "blocked"),
            ask("ask-docker", r"^docker"),
            allow("allow-echo", r"^echo($|\s)"),
            redirect("allow-local", ".*", true),
        ]);
        let cases = [
            ("echo hi > report.txt", PreToolResult::Allow),
            ("rm file", PreToolResult::Deny),
            ("docker build", PreToolResult::Ask),
            ("cargo doc --open", PreToolResult::Modify),
        ];
        let rows: Vec<_> = cases
            .iter()
            .map(|(command, computed)| {
                let recorded = if *computed == PreToolResult::Ask {
                    PreToolResult::Allow
                } else {
                    PreToolResult::Ask
                };
                bash_row_in(command, 1, recorded, cwd)
            })
            .collect();

        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        let computed: BTreeMap<_, _> = report
            .divergences
            .iter()
            .map(|row| (row.command.as_str(), row.computed))
            .collect();

        assert_eq!(computed.len(), cases.len());
        for (command, expected) in cases {
            assert_eq!(computed[command], expected, "case {command:?}");
        }
        for row in &report.divergences {
            let json = serde_json::to_value(row).unwrap();
            if row.computed == PreToolResult::Deny {
                assert_eq!(json["rule"], "deny-rm");
                assert_eq!(json["reason"], "blocked");
            } else {
                assert!(json.get("rule").is_none());
                assert!(json.get("reason").is_none());
                assert!(!replay_divergence_label(row).contains('\n'));
            }
        }
    }

    #[test]
    fn replay_flags_lost_allow_regression() {
        let engine = engine_with_bash(vec![allow("allow-ls", r"^ls($|\s)")]);
        let rows = vec![
            bash_row("ls -la", 5, PreToolResult::Allow), // still allowed → unchanged
            bash_row("git status", 3, PreToolResult::Allow), // candidate no longer allows → lost
            bash_row("cargo build", 2, PreToolResult::Ask), // still prompts → unchanged
        ];
        let report = build_replay_report(&rows, &engine, None, None, Default::default());

        assert_eq!(report.total_evaluated, 10);
        assert_eq!(report.lost_allow_count, 3);
        assert_eq!(replay_failure(&report), Some(ReplayFailure::LostAllow));
        let lost: Vec<_> = report
            .divergences
            .iter()
            .filter(|row| row.classification == "lost-allow")
            .collect();
        assert_eq!(lost.len(), 1);
        assert_eq!(lost[0].command, "git status");
    }

    #[test]
    fn replay_reports_newly_allowed_as_improvement() {
        let engine = engine_with_bash(vec![allow("allow-ls", r"^ls($|\s)")]);
        let rows = vec![bash_row("ls -la", 4, PreToolResult::Ask)]; // was prompted, now allowed
        let report = build_replay_report(&rows, &engine, None, None, Default::default());

        assert_eq!(report.newly_allowed_count, 4);
        assert_eq!(report.lost_allow_count, 0);
        assert_eq!(report.divergences[0].classification, "newly-allowed");
    }

    #[test]
    fn replay_human_labels_include_custom_modes() {
        assert_eq!(
            replay_command_label("ls", Some(&"review-only".parse().unwrap())),
            "ls [mode=review-only]"
        );
        assert_eq!(replay_command_label("ls", None), "ls");
        assert_eq!(
            replay_command_label("ls", Some(&"review\n\u{1b}[31m".parse().unwrap())),
            r"ls [mode=review\n\u{1b}[31m]"
        );
    }

    #[test]
    fn replay_uses_recorded_mode_and_reports_it_on_divergence() {
        let mut review_allow = allow("review-ls", r"^ls");
        review_allow.modes = Some(BTreeSet::from(["review-only".parse().unwrap()]));
        let engine = engine_with_bash(vec![review_allow]);
        let rows = vec![
            bash_row_mode(
                "ls",
                1,
                PreToolResult::Ask,
                "/",
                Some("review-only".parse().unwrap()),
            ),
            bash_row_mode(
                "ls",
                1,
                PreToolResult::Ask,
                "/",
                Some("Review-only".parse().unwrap()),
            ),
            bash_row("ls", 1, PreToolResult::Ask),
        ];

        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        assert_eq!(report.total_evaluated, 3);
        assert_eq!(report.newly_allowed_count, 1);
        assert_eq!(report.divergences.len(), 1);
        assert!(replay_divergence_label(&report.divergences[0]).contains("[mode=review-only]"));
        assert_eq!(
            report.divergences[0].permission_mode,
            Some("review-only".parse().unwrap())
        );
    }

    #[test]
    fn replay_result_filter_limits_scope() {
        let engine = engine_with_bash(vec![allow("allow-ls", r"^ls($|\s)")]);
        let rows = vec![
            bash_row("ls -la", 4, PreToolResult::Ask), // ask → would be newly-allowed
            bash_row("git x", 2, PreToolResult::Allow), // allow → would be lost-allow
        ];
        // Filtering to recorded=Allow evaluates only the git row.
        let report = build_replay_report(
            &rows,
            &engine,
            Some(PreToolResult::Allow),
            None,
            Default::default(),
        );

        assert_eq!(report.total_evaluated, 2);
        assert_eq!(report.lost_allow_count, 2);
        assert_eq!(report.newly_allowed_count, 0);
    }

    #[test]
    fn replay_empty_rows_yield_an_empty_report() {
        let engine = engine_with_bash(vec![]);
        let report = build_replay_report(&[], &engine, None, None, Default::default());
        assert_eq!(report.total_evaluated, 0);
        assert_eq!(report.lost_allow_count, 0);
        assert_eq!(report.newly_allowed_count, 0);
        assert!(report.divergences.is_empty());
        assert_eq!(replay_failure(&report), None);
    }

    #[test]
    fn replay_classifies_command_and_redirect_policy_as_newly_allowed() {
        let rows = vec![bash_row_in(
            "echo hi > out.txt",
            2,
            PreToolResult::Ask,
            "/tmp",
        )];
        let engine = engine_with_bash(vec![
            allow("allow-echo", r"^echo($|\s)"),
            redirect("allow-local-redirect", ".*", true),
        ]);

        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        assert_eq!(report.newly_allowed_count, 2);
        assert_eq!(report.divergences[0].classification, "newly-allowed");
    }

    #[test]
    fn replay_applies_redirect_policy_to_rewritten_commands() {
        let rows = vec![bash_row_in("echo", 1, PreToolResult::Modify, "/tmp")];
        let engine = engine_with_bash(vec![modify(
            "redirecting-echo",
            r"^echo$",
            "echo > report.txt",
        )]);

        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        assert_eq!(report.divergences[0].computed, PreToolResult::Ask);
    }

    #[test]
    fn replay_revalidates_argument_filtered_redirects() {
        let rows = vec![bash_row_in(
            "cargo doc --open > report.txt",
            1,
            PreToolResult::Modify,
            "/tmp",
        )];
        let engine = engine_with_bash(vec![
            filter("strip-open", r"^cargo doc.*--open", "--open", None),
            allow("allow-cargo-doc", r"^cargo doc"),
        ]);

        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        assert_eq!(report.divergences[0].computed, PreToolResult::Ask);
    }

    #[test]
    fn replay_skips_rows_without_a_command_field() {
        let engine = engine_with_bash(vec![allow("allow-ls", r"^ls")]);
        let rows = vec![ReportRow {
            tool_name: "Bash".to_string(),
            arguments: serde_json::json!({ "not_command": "ls" }),
            result: PreToolResult::Allow,
            count: 3,
            rule: None,
            rules: Vec::new(),
            cwd: String::new(),
            permission_mode: None,
        }];
        let report = build_replay_report(&rows, &engine, None, None, Default::default());
        // A Bash row missing its command is skipped, not counted or misclassified.
        assert_eq!(report.total_evaluated, 0);
        assert!(report.divergences.is_empty());
    }

    #[test]
    fn replay_normalizes_in_cwd_absolute_paths_with_the_recorded_cwd() {
        // The hook recorded an Allow for an in-cwd absolute path. A relative-path allow-rule only
        // matches once the command is normalized against the cwd it ran under, so replaying with the
        // recorded cwd must reproduce the Allow (no lost-approval) rather than diverging.
        let engine = engine_with_bash(vec![allow("allow-cat-src", r"^cat src/")]);
        let rows = vec![bash_row_in(
            "cat /work/proj/src/main.rs",
            1,
            PreToolResult::Allow,
            "/work/proj",
        )];

        let report = build_replay_report(&rows, &engine, None, None, Default::default());

        assert_eq!(
            report.lost_allow_count, 0,
            "cwd normalization reproduces the Allow"
        );
        assert!(report.divergences.is_empty());
    }

    #[test]
    fn historical_rows_without_cwd_are_filtered() {
        let row = bash_row_in("echo hi > out.txt", 3, PreToolResult::Ask, "");
        let engine = engine_with_bash(vec![]);
        let report = build_replay_report(from_ref(&row), &engine, None, None, Default::default());

        assert_eq!((report.total_evaluated, report.skipped_no_cwd), (0, 3));
        assert_eq!(
            replay_failure(&report),
            Some(ReplayFailure::NoReproducibleCwd)
        );
        assert_eq!(
            replay_failure_message(&report),
            Some("Replay cannot verify the candidate: every in-scope historical record lacks cwd")
        );
        assert!(exact_ask_suggestions(from_ref(&row), &engine).is_empty());
        assert!(build_redirect_suggestions(&[row], 1, 10, &engine).is_empty());
    }

    #[test]
    fn suggest_empty_rows_yield_no_suggestions() {
        assert!(
            build_suggestions(
                &[],
                MatchMode::Exact,
                SuggestAction::Ask,
                2,
                &empty_engine()
            )
            .is_empty()
        );
    }

    #[tokio::test]
    async fn suggest_selects_outcomes_before_hash_and_cwd_accounting() {
        let _guard = setup_isolated_xdg_config();
        let logs = tempfile::tempdir().unwrap();
        let mut lines = Vec::new();
        for (tool, result, count) in [
            ("Bash", "ask", 1),
            ("Bash", "passthrough", 2),
            ("Read", "ask", 3),
            ("Read", "passthrough", 4),
            ("Read", "deny", 5),
        ] {
            for hash in ["wanted", "other"] {
                let line = log_line(
                    json!({"tool_name":tool,"tool_args":r#"{"command":"echo hi"}"#,"result":result,"rules_hash":hash}),
                );
                lines.extend(std::iter::repeat_n(line, count));
            }
        }
        tokio::fs::write(logs.path().join("hooks.log"), lines.join("\n"))
            .await
            .unwrap();
        let mut opts = suggest_options(logs.path().into());
        opts.all_rules = false;
        opts.rules_hash = Some("wanted".into());
        for (result, count) in [
            (None, 8),
            (Some(PreToolResult::Ask), 4),
            (Some(PreToolResult::Passthrough), 6),
        ] {
            opts.result = result;
            let (rules, scope) = collect_suggestions(&opts).await.unwrap();
            assert!(rules.is_empty());
            assert!(
                scope.contains(&format!("skipped {count} record(s) from other rule sets")),
                "{scope}"
            );
            assert!(
                scope.contains(&format!(
                    "Skipped {count} historical record(s) without a recorded cwd"
                )),
                "{scope}"
            );
        }
    }

    #[tokio::test]
    async fn suggestion_scope_discloses_cwd_less_history() {
        let (_dir, mut opts) =
            logged_suggest(&[bash_row_in("echo hi", 2, PreToolResult::Ask, "")]).await;
        opts.action = Some(SuggestAction::AllowRedirect);
        let (suggestions, scope) = collect_suggestions(&opts).await.unwrap();
        assert!(suggestions.is_empty());
        assert!(scope.contains("Skipped 2 historical record(s) without a recorded cwd"));
        assert!(scope.contains("apply in every project"));
    }

    #[test]
    fn redirect_suggestion_names_include_scope() {
        assert_ne!(
            redirect_suggestion_name(r"^target$", false, RedirectDirection::Output),
            redirect_suggestion_name(r"^target$", true, RedirectDirection::Output)
        );
        assert_ne!(
            redirect_suggestion_name(r"^target$", false, RedirectDirection::Output),
            redirect_suggestion_name(r"^target$", false, RedirectDirection::Input)
        );
        // Names are persisted in suggested config, so pin the semantic lowercase identity input.
        assert_eq!(
            redirect_suggestion_name(r"^target$", false, RedirectDirection::Input),
            format!(
                "suggested-redirect-{}",
                short_hash("^target$\nallow_local=false\ndirection=input")
            )
        );
    }

    #[test]
    fn suggest_omits_fully_authorized_redirect_leaf_with_stale_cwd() {
        let engine = engine_with_bash(vec![
            allow("allow-echo", r"^echo($|\s)"),
            redirect("allow-dev-null", r"^/dev/null$", false),
        ]);
        let rows = vec![bash_row_in(
            "echo hi >/dev/null",
            4,
            PreToolResult::Ask,
            "/removed-worktree",
        )];

        assert!(exact_ask_suggestions(&rows, &engine).is_empty());
    }

    #[test]
    fn suggest_filters_already_allowed_leaves() {
        // Already-allowed leaves wouldn't prompt the user, so suggesting a rule for them would
        // be noise.
        let engine = engine_with_bash(vec![allow("allow-head", r"^head($|\s)")]);
        let rows = vec![
            bash_row("head -5 Cargo.toml", 4, PreToolResult::Ask),
            bash_row("tail -20 Cargo.toml", 3, PreToolResult::Ask),
        ];
        let suggestions = exact_ask_suggestions(&rows, &engine);

        assert_eq!(suggestions.len(), 1);
        let suggestion = &suggestions[0];
        assert_eq!(suggestion.rule.pattern, r"^tail \-20 Cargo\.toml$",);
        assert_eq!(suggestion.count, 3);
    }

    #[test]
    fn suggest_filters_leaves_in_a_compound_command() {
        let engine = engine_with_bash(vec![allow("allow-head", r"^head($|\s)")]);
        let rows = vec![bash_row(
            "head -5 Cargo.toml && tail -20 Cargo.toml",
            4,
            PreToolResult::Ask,
        )];
        let suggestions = exact_ask_suggestions(&rows, &engine);

        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].rule.pattern, r"^tail \-20 Cargo\.toml$",);
        assert_eq!(suggestions[0].count, 4);
    }

    #[test]
    fn suggest_keeps_redirect_prompted_leaves_for_ask_and_deny() {
        let engine = engine_with_bash(vec![allow("allow-echo", r"^echo($|\s)")]);
        let rows = vec![bash_row("echo hi > output.txt", 5, PreToolResult::Ask)];

        for action in [SuggestAction::Ask, SuggestAction::Deny] {
            let suggestions = build_suggestions(&rows, MatchMode::Exact, action, 1, &engine);
            assert_eq!(suggestions.len(), 1, "action {action:?}");
        }
        assert!(
            build_suggestions(&rows, MatchMode::Exact, SuggestAction::Allow, 1, &engine,)
                .is_empty()
        );
    }

    #[test]
    fn suggest_keeps_bailed_commands_even_when_allowed() {
        // A bailed command (e.g., one with command substitution) is never `Allowed` by the
        // canonical evaluation never allows a bailed command, so it must remain suggestible.
        let engine = engine_with_bash(vec![allow("allow-echo", r"^echo($|\s)")]);
        let rows = vec![bash_row("echo $(date)", 4, PreToolResult::Ask)];
        let suggestions = exact_ask_suggestions(&rows, &engine);

        assert_eq!(suggestions.len(), 1);
        assert_eq!(
            suggestions[0].rule.pattern,
            format!("^{}$", regex::escape("echo $(date)"))
        );
    }

    const ALLOW_HEAD: &str = r#"[[bash_rules]]
name = "allow-head"
pattern = "^head($|\\s)"
action = { type = "Allow" }
"#;

    #[tokio::test]
    async fn suggest_with_active_config_filters_already_allowed_leaves() {
        let (dir, opts) = logged_suggest(&[
            bash_row("head -5 Cargo.toml", 1, PreToolResult::Ask),
            bash_row("tail -20 Cargo.toml", 1, PreToolResult::Ask),
        ])
        .await;
        install_policy(dir.path(), ALLOW_HEAD).await;
        let (suggestions, _scope) = collect_suggestions(&opts).await.unwrap();

        assert_eq!(
            suggestions.len(),
            1,
            "already-allowed head must be filtered"
        );
        assert!(matches!(&suggestions[0], Suggestion::Bash(s) if s.rule.pattern.contains("tail")));
    }

    #[tokio::test]
    async fn suggest_empty_when_all_leaves_are_already_allowed() {
        let (dir, opts) =
            logged_suggest(&[bash_row("head -5 Cargo.toml", 1, PreToolResult::Ask)]).await;
        install_policy(dir.path(), ALLOW_HEAD).await;
        let (suggestions, _scope) = collect_suggestions(&opts).await.unwrap();

        assert!(
            suggestions.is_empty(),
            "all-head-allowed: no suggestions expected, got {:?}",
            suggestions
        );
    }

    #[test]
    fn lint_empty_rule_lists_have_no_findings() {
        // Some(vec![]) (an explicitly-empty list) must not error, unlike a dropped rule.
        let config = UserConfig {
            pattern_fragments: None,
            bash_path_aliases_deny_unconfigured: false,
            bash_path_aliases: BTreeSet::new(),
            bash_rules: Some(vec![]),
            tool_rules: Some(vec![]),
        };
        let report = build_lint_report(&config, true).unwrap();
        assert_eq!(report.ignored_count, 0);
        assert!(report.errors.is_empty());
        assert!(report.warnings.is_empty());
    }
}
