use std::{
    env,
    path::{Path, PathBuf},
    process::exit,
};

use clap::{Args, Parser, Subcommand};
use hooks::result::PreToolResult;
use mcp::McpServers;
use miette::{IntoDiagnostic, WrapErr};
#[cfg(feature = "mimalloc")]
use mimalloc::MiMalloc;
use tokio::runtime::Builder;
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

use crate::execution::CliExit;

mod api_pricing;
mod approval_tui;
#[cfg(test)]
mod benchmarks;
mod checks;
mod combined_graphs;
mod cost_report;
mod execution;
mod hashing;
mod hooks;
mod mcp;
mod permission_mode;
mod persistence;
mod pi_cost;
mod project_config;
mod repository;
mod rules;
#[cfg(test)]
mod test_helpers;
mod test_runner;
mod tui;
mod user_config;

// Feature gating preserves system-allocator builds for native use and comparisons.
#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: MiMalloc = MiMalloc;

fn main() -> miette::Result<()> {
    // Cargo supplies --bench; the fallback keeps CLI code reachable to unit-test dead-code lints.
    #[cfg(test)]
    if env::args().any(|arg| arg == "--bench") {
        return benchmarks::run();
    }
    let result = run_cli();
    if let Err(error) = &result
        && let Some(code) = error.downcast_ref::<CliExit>()
    {
        exit(code.0);
    }
    result
}

struct TerminalRestore;

impl Drop for TerminalRestore {
    fn drop(&mut self) {
        ratatui::restore();
    }
}

fn run_cli() -> miette::Result<()> {
    let cli = Cli::parse();
    // Any non-MCP dispatch path reaching execution::submit must be listed here for signal-driven drain.
    // MCP hosts own their scopes; the interactive installer intentionally bypasses supervision.
    let scoped = matches!(
        &cli.command,
        Command::ApproveProject { .. }
            | Command::Hooks {
                subcommand: HooksCommand::Exec
            }
            | Command::Test {
                subcommand: TestCommand::ProjectTools { .. } | TestCommand::Checks { .. }
            }
    );
    // New stdin-reading MCP servers must be listed here; their uncancellable reads would otherwise
    // keep ordinary runtime teardown waiting after owned-work drain.
    let input_host = matches!(
        &cli.command,
        Command::Hooks {
            subcommand: HooksCommand::Exec
        } | Command::Mcp {
            server: McpServers::GitReadOnly | McpServers::JjReadOnly | McpServers::ProjectTools
        }
    );
    let runtime = Builder::new_multi_thread()
        .enable_all()
        .build()
        .into_diagnostic()
        .wrap_err("Failed to start CLI runtime")?;
    let result = runtime.block_on(async {
        if scoped {
            execution::run_with_signals(dispatch(cli.command)).await
        } else {
            dispatch(cli.command).await
        }
    });
    if input_host {
        // Host admission is closed and owned work settled; uncancellable stdin syscalls must
        // not keep runtime destruction waiting. Other commands retain ordinary teardown.
        runtime.shutdown_background();
    }
    result
}

async fn dispatch(command: Command) -> miette::Result<()> {
    match command {
        Command::ApiPricing { dir, cost_args } => {
            init_cost_report_tracing();
            let dir = resolve_claude_logs_dir(dir)?;
            let timezone = parse_date_timezone(&cost_args.timezone)?;
            let filter = cost_args.time_filter(timezone)?;
            let report_mode = cost_args.report_mode();
            print_time_range_filter(&filter, timezone);
            api_pricing::run(
                &dir,
                timezone,
                cost_args.conversations,
                &filter,
                report_mode,
            )
            .await?;
        }
        Command::Graphs { subcommand } => match subcommand {
            GraphsCommand::All {
                claude_dir,
                pi_dir,
                cost_args,
            } => {
                init_cost_report_tracing();
                let claude_dir = resolve_optional_logs_dir(
                    claude_dir,
                    ".claude/projects",
                    "Claude logs",
                    "claude-dir",
                )?;
                let pi_dir = resolve_optional_logs_dir(
                    pi_dir,
                    ".pi/agent/sessions",
                    "pi sessions",
                    "pi-dir",
                )?;
                let timezone = parse_date_timezone(&cost_args.timezone)?;
                let filter = cost_args.time_filter(timezone)?;
                let report_mode = cost_args.report_mode();
                print_time_range_filter(&filter, timezone);
                combined_graphs::run_graphs(
                    claude_dir.as_deref(),
                    pi_dir.as_deref(),
                    timezone,
                    cost_args.conversations,
                    &filter,
                    report_mode,
                )
                .await?;
            }
            GraphsCommand::Claude { dir, cost_args } => {
                init_cost_report_tracing();
                let dir = resolve_claude_logs_dir(dir)?;
                let timezone = parse_date_timezone(&cost_args.timezone)?;
                let filter = cost_args.time_filter(timezone)?;
                let report_mode = cost_args.report_mode();
                print_time_range_filter(&filter, timezone);
                api_pricing::run_graphs(
                    &dir,
                    timezone,
                    cost_args.conversations,
                    &filter,
                    report_mode,
                )
                .await?;
            }
            GraphsCommand::Pi { dir, cost_args } => {
                init_cost_report_tracing();
                let dir = resolve_pi_sessions_dir(dir)?;
                let timezone = parse_date_timezone(&cost_args.timezone)?;
                let filter = cost_args.time_filter(timezone)?;
                let report_mode = cost_args.report_mode();
                print_time_range_filter(&filter, timezone);
                pi_cost::run_graphs(
                    &dir,
                    timezone,
                    cost_args.conversations,
                    &filter,
                    report_mode,
                )
                .await?;
            }
        },
        Command::Pi { subcommand } => match subcommand {
            PiCommand::Cost { dir, cost_args } => {
                init_cost_report_tracing();
                let dir = resolve_pi_sessions_dir(dir)?;
                let timezone = parse_date_timezone(&cost_args.timezone)?;
                let filter = cost_args.time_filter(timezone)?;
                let report_mode = cost_args.report_mode();
                print_time_range_filter(&filter, timezone);
                pi_cost::run(
                    &dir,
                    timezone,
                    cost_args.conversations,
                    &filter,
                    report_mode,
                )
                .await?;
            }
        },
        Command::Mcp { server } => {
            server.run().await?;
        }
        Command::ApproveProject { project_dir } => {
            let terminal = ratatui::init();
            let restore = TerminalRestore;
            let app = approval_tui::ApprovalApp::new(project_dir).await?;
            let approved = app.run(terminal).await;

            drop(restore);

            match approved {
                Ok(true) => {
                    println!("✓ Project tools approved successfully!");
                    Ok(())
                }
                Ok(false) => {
                    eprintln!("✗ Approval cancelled");
                    Err(CliExit(1).into())
                }
                Err(e) => Err(e),
            }?;
        }
        Command::Hooks { subcommand } => {
            hooks::exec_hooks(subcommand).await?;
        }
        Command::Rules { subcommand } => {
            rules::exec_rules(subcommand).await?;
        }
        Command::Test { subcommand } => {
            test_runner::exec_test(subcommand).await?;
        }
    }

    Ok(())
}

#[derive(Debug, Clone, Args)]
struct CostCommandArgs {
    /// Timezone for interpreting date-only and naive datetime inputs (local or utc)
    #[arg(long, default_value = "local")]
    timezone: String,
    /// Aggregate by conversation/session instead of by date
    #[arg(long)]
    conversations: bool,
    /// Show token counts instead of dollar costs
    #[arg(long)]
    tokens: bool,
    /// Only include the last N calendar days (e.g. `--last-days 7`),
    /// counting from today at midnight in the command --timezone.
    /// N must be ≥ 1. Mutually exclusive with --start-time.
    #[arg(long, value_name = "DAYS", conflicts_with("start_time"))]
    last_days: Option<u64>,
    /// Start time for filtering messages (ISO 8601 format, e.g., "2025-01-01T00:00:00Z" or "2025-01-01")
    /// Date-only and naive datetime inputs use the command --timezone (default: local)
    #[arg(long, value_name = "DATETIME")]
    start_time: Option<String>,
    /// End time for filtering messages (ISO 8601 format, e.g., "2025-01-01T23:59:59Z" or "2025-01-01")
    /// Date-only and naive datetime inputs use the command --timezone (default: local)
    #[arg(long, value_name = "DATETIME")]
    end_time: Option<String>,
}

impl CostCommandArgs {
    fn time_filter(
        &self,
        timezone: cost_report::DateTimezone,
    ) -> miette::Result<cost_report::TimeRangeFilter> {
        if let Some(days) = self.last_days {
            cost_report::TimeRangeFilter::with_last_days(days, timezone, self.end_time.clone())
        } else {
            cost_report::TimeRangeFilter::new(
                self.start_time.clone(),
                self.end_time.clone(),
                timezone,
            )
        }
    }

    fn report_mode(&self) -> cost_report::ReportMode {
        if self.tokens {
            cost_report::ReportMode::Tokens
        } else {
            cost_report::ReportMode::Cost
        }
    }
}

fn init_cost_report_tracing() {
    // Default to info-level so cost_analyzer's parse-failure and
    // unrecognized-model events reach the operator without setting RUST_LOG.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .try_init();
}

fn parse_date_timezone(timezone: &str) -> miette::Result<cost_report::DateTimezone> {
    cost_report::parse_timezone(timezone)
}

fn print_time_range_filter(
    filter: &cost_report::TimeRangeFilter,
    timezone: cost_report::DateTimezone,
) {
    if filter.is_unrestricted() {
        return;
    }

    println!("Applying time range filter:");
    if let Some(start) = filter.start {
        println!("  Start: {}", timezone.display_timestamp(&start));
    }
    if let Some(end) = filter.end {
        println!("  End:   {}", timezone.display_timestamp(&end));
    }
    println!();
}

fn resolve_pi_sessions_dir(override_dir: Option<PathBuf>) -> miette::Result<PathBuf> {
    resolve_logs_dir(override_dir, ".pi/agent/sessions", "pi sessions")
}

fn resolve_claude_logs_dir(override_dir: Option<PathBuf>) -> miette::Result<PathBuf> {
    resolve_logs_dir(override_dir, ".claude/projects", "Claude logs")
}

/// A combined graph must work when only one tool is installed, so unavailable
/// defaults are skipped; explicit paths stay strict so typos cannot hide data.
fn resolve_optional_logs_dir(
    override_dir: Option<PathBuf>,
    home_relative_default: &str,
    kind: &str,
    flag: &str,
) -> miette::Result<Option<PathBuf>> {
    if let Some(dir) = override_dir {
        validate_logs_dir(&dir, kind)?;
        return Ok(Some(dir));
    }

    let Some(home) = env::var_os("HOME") else {
        eprintln!("Warning: HOME is not set; skipping {kind} source. Pass --{flag} to include it.");
        return Ok(None);
    };

    let dir = PathBuf::from(home).join(home_relative_default);
    if !dir.is_dir() {
        eprintln!(
            "Warning: default {kind} directory '{}' is unavailable; skipping this source. \
             Pass --{flag} to include it.",
            dir.display()
        );
        return Ok(None);
    }

    Ok(Some(dir))
}

fn resolve_logs_dir(
    override_dir: Option<PathBuf>,
    home_relative_default: &str,
    kind: &str,
) -> miette::Result<PathBuf> {
    let dir = if let Some(dir) = override_dir {
        dir
    } else {
        let Some(home) = env::var_os("HOME") else {
            return Err(miette::miette!(
                "HOME is not set; pass --dir to specify the {kind} directory"
            ));
        };

        PathBuf::from(home).join(home_relative_default)
    };

    validate_logs_dir(&dir, kind)?;
    Ok(dir)
}

fn validate_logs_dir(dir: &Path, kind: &str) -> miette::Result<()> {
    if !dir
        .try_exists()
        .into_diagnostic()
        .wrap_err_with(|| format!("Failed to check {kind} directory '{}'", dir.display()))?
    {
        return Err(miette::miette!(
            "{kind} directory '{}' does not exist",
            dir.display()
        ));
    }

    if !dir.is_dir() {
        return Err(miette::miette!(
            "{kind} path '{}' is not a directory",
            dir.display()
        ));
    }

    Ok(())
}

#[derive(Debug, Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    ApiPricing {
        /// The directory to analyze for API usage (defaults to ~/.claude/projects)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        #[command(flatten)]
        cost_args: CostCommandArgs,
    },
    /// Render chart-focused cost/token graphs
    Graphs {
        #[command(subcommand)]
        subcommand: GraphsCommand,
    },
    /// Analyze pi session logs
    Pi {
        #[command(subcommand)]
        subcommand: PiCommand,
    },
    /// Runs one of the mcp servers
    Mcp {
        #[command(subcommand)]
        server: McpServers,
    },
    /// Approve project-configured tools and checks for the project-tools MCP server
    ApproveProject {
        /// The project directory containing .config/tools.toml
        project_dir: PathBuf,
    },
    /// Execute and test hooks
    Hooks {
        #[command(subcommand)]
        subcommand: HooksCommand,
    },
    /// Inspect or evaluate rule behavior, and validate or author bash/tool permission rules
    Rules {
        #[command(subcommand)]
        subcommand: RulesCommand,
    },
    /// Run project tests and tools
    Test {
        #[command(subcommand)]
        subcommand: TestCommand,
    },
}

#[derive(Debug, Subcommand)]
enum RulesCommand {
    /// Report ignored rules; with --strict, also empty-mode, likely-shadowed, and over-broad rules
    Lint {
        /// Custom config file path (defaults to ~/.config/moriarty/tool_rules.toml)
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// Output as JSON instead of human-readable text
        #[arg(long)]
        json: bool,
        /// Also warn about empty modes, likely-shadowed rules, and over-broad Allow rules
        #[arg(long)]
        strict: bool,
    },
    /// Summarize completed hook outcomes by day or recorded working directory
    Report {
        /// Directory containing hook logs (defaults to ~/.local/state/moriarty/hooks)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        /// Only include results at or after this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        start_time: Option<String>,
        /// Only include results before this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        end_time: Option<String>,
        /// Timezone for date grouping and for interpreting date-only and naive datetime inputs (local or utc)
        #[arg(long, default_value = "local")]
        timezone: String,
        /// Group by the exact recorded working directory instead of calendar day
        #[arg(long)]
        directories: bool,
        /// Only include records produced by the currently installed rule set
        #[arg(long)]
        current_rules: bool,
    },
    /// List the merged pattern fragments (built-in defaults plus user-defined) usable in patterns
    ListFragments {
        /// Custom config file path (defaults to ~/.config/moriarty/tool_rules.toml)
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// Output as JSON instead of a table
        #[arg(long)]
        json: bool,
    },
    /// Print a canonical example tool_rules.toml covering every rule and action variant
    Schema {
        /// Output the parsed config as JSON instead of TOML
        #[arg(long)]
        json: bool,
    },
    /// Print a paste-ready starter pack of allow-rules for common read-only commands
    Starter {
        /// Output as JSON instead of TOML
        #[arg(long)]
        json: bool,
    },
    /// Suggest Bash and tool rules from hook logs, using recorded mode scope when reconstructable
    Suggest {
        /// Directory containing hook logs (defaults to ~/.local/state/moriarty/hooks)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        /// Only include results at or after this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        start_time: Option<String>,
        /// Only include results before this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        end_time: Option<String>,
        /// Timezone for interpreting date-only and naive datetime inputs (local or utc)
        #[arg(long, default_value = "local")]
        timezone: String,
        /// Recorded hook outcome (default: Bash ask; other tools ask or passthrough).
        /// Passthrough is a hook result, not user approval.
        #[arg(long, value_enum)]
        result: Option<PreToolResult>,
        /// Maximum number of suggestions to emit
        #[arg(long, default_value_t = 10)]
        limit: usize,
        /// Only suggest rules supported by at least this many events
        #[arg(long, default_value_t = 2)]
        min_count: u64,
        /// Bash pattern shape (tool fields always use equality): a fully-literal exact match per leaf, a program-name prefix,
        /// or a fuzzy per-program generalization over observed subcommands
        #[arg(long = "match", value_enum, default_value = "exact")]
        match_mode: rules::MatchMode,
        /// Action for generated rules (defaults to ask, or deny when --result deny).
        /// allow and target-scoped allow-redirect require --match exact.
        #[arg(long, value_enum)]
        action: Option<rules::SuggestAction>,
        /// Mine every recorded line, not just those produced by the rules currently in force
        #[arg(long)]
        all_rules: bool,
        /// Mine only lines recorded under this exact rule-set hash (default: the active config's hash)
        #[arg(long, value_name = "HASH")]
        rules_hash: Option<String>,
        /// Output as JSON (rule and count, plus observed_commands for Bash) instead of TOML
        #[arg(long)]
        json: bool,
    },
    /// Replay Bash decisions in their recorded permission modes against a candidate config
    Replay {
        /// Directory containing hook logs (defaults to ~/.local/state/moriarty/hooks)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        /// Candidate config to evaluate against (defaults to ~/.config/moriarty/tool_rules.toml)
        #[arg(short, long)]
        config: Option<PathBuf>,
        /// Only replay commands recorded at or after this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        start_time: Option<String>,
        /// Only replay commands recorded before this time (ISO 8601; date-only and naive inputs use --timezone)
        #[arg(long, value_name = "DATETIME")]
        end_time: Option<String>,
        /// Timezone for interpreting date-only and naive datetime inputs (local or utc)
        #[arg(long, default_value = "local")]
        timezone: String,
        /// Only replay commands whose recorded outcome was this (e.g. allow to guard auto-approvals)
        #[arg(long, value_enum)]
        result: Option<PreToolResult>,
        /// Replay every recorded line, not just those produced by the rules currently in force
        #[arg(long)]
        all_rules: bool,
        /// Replay only lines recorded under this exact rule-set hash (default: the active config's hash)
        #[arg(long, value_name = "HASH")]
        rules_hash: Option<String>,
        /// Output as JSON instead of human-readable text
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum GraphsCommand {
    /// Render combined Claude/API and pi usage graphs
    All {
        /// The directory to analyze for Claude/API usage (defaults to ~/.claude/projects)
        #[arg(long)]
        claude_dir: Option<PathBuf>,
        /// The directory to analyze for pi session usage (defaults to ~/.pi/agent/sessions)
        #[arg(long)]
        pi_dir: Option<PathBuf>,
        #[command(flatten)]
        cost_args: CostCommandArgs,
    },
    /// Render Claude/API usage graphs
    Claude {
        /// The directory to analyze for API usage (defaults to ~/.claude/projects)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        #[command(flatten)]
        cost_args: CostCommandArgs,
    },
    /// Render pi session usage graphs
    Pi {
        /// The directory to analyze for pi session usage
        #[arg(short, long)]
        dir: Option<PathBuf>,
        #[command(flatten)]
        cost_args: CostCommandArgs,
    },
}

#[derive(Debug, Subcommand)]
enum PiCommand {
    /// Analyze pi session cost reports
    Cost {
        /// The directory to analyze for pi session usage
        #[arg(short, long)]
        dir: Option<PathBuf>,
        #[command(flatten)]
        cost_args: CostCommandArgs,
    },
}

#[derive(Debug, Subcommand)]
enum HooksCommand {
    /// Execute hook with input and log the results
    Exec,
    /// Generate a JSON report of recorded PreToolUse hook results
    Report(HooksReportArgs),
}

#[derive(Debug, Args)]
struct HooksReportArgs {
    /// Directory containing hook logs (defaults to ~/.local/state/moriarty/hooks)
    #[arg(short, long)]
    dir: Option<PathBuf>,
    /// Only include results at or after this time (ISO 8601, e.g. "2026-01-01"; date-only and naive inputs use --timezone)
    #[arg(long, value_name = "DATETIME")]
    start_time: Option<String>,
    /// Only include results before this time (ISO 8601, e.g. "2026-01-01"; date-only and naive inputs use --timezone)
    #[arg(long, value_name = "DATETIME")]
    end_time: Option<String>,
    /// Only include calls to this tool (exact match)
    #[arg(long)]
    tool: Option<String>,
    /// Only include results with this outcome
    #[arg(long, value_enum)]
    result: Option<PreToolResult>,
    /// Timezone for interpreting date-only and naive datetime inputs (local or utc)
    #[arg(long, default_value = "local")]
    timezone: String,
}

#[derive(Debug, Subcommand)]
enum TestCommand {
    /// Run all configured project tools in parallel
    ProjectTools {
        /// The project directory containing .config/tools.toml
        #[arg(default_value = ".")]
        project_dir: PathBuf,
    },
    /// Run all configured project checks in parallel
    Checks {
        /// The project directory containing .config/tools.toml
        #[arg(default_value = ".")]
        project_dir: PathBuf,
    },
    /// Test a rule suite against an explicit candidate policy
    Rules {
        /// TOML rule suite to evaluate
        suite: PathBuf,

        /// Candidate tool and bash rule policy
        #[arg(short, long)]
        config: PathBuf,

        /// Default evaluation directory (defaults to the process cwd)
        #[arg(long)]
        cwd: Option<PathBuf>,

        /// Output the complete report as JSON
        #[arg(long)]
        json: bool,
    },
    /// Test bash command against configured rules
    BashRules {
        /// Command to test (if not provided, reads from stdin)
        command: Option<String>,

        /// Custom config file path (defaults to ~/.config/moriarty/tool_rules.toml)
        #[arg(short, long)]
        config: Option<PathBuf>,

        /// Output as JSON instead of pretty-printed
        #[arg(long)]
        json: bool,

        /// Show how the command splits into leaves and which rule matched each, then the decision
        #[arg(long)]
        explain: bool,

        /// Simulate the hook working directory for path normalization (defaults to the process cwd)
        #[arg(long)]
        cwd: Option<PathBuf>,

        /// Simulate an exact, non-blank permission mode name (omit for a mode-less evaluation)
        #[arg(long)]
        mode: Option<permission_mode::PermissionMode>,
    },
}

#[cfg(test)]
mod tests {
    use std::{
        env,
        ffi::OsString,
        path::{Path, PathBuf},
    };

    use clap::Parser;
    use tempfile::TempDir;

    use super::{
        Cli, Command, GraphsCommand, HooksCommand, PiCommand, PreToolResult, RulesCommand,
        TestCommand, parse_date_timezone, resolve_claude_logs_dir, resolve_pi_sessions_dir,
    };
    use crate::{
        cost_report::DateTimezone, permission_mode::PermissionMode, test_helpers::TestEnvVarGuard,
    };

    fn with_home<R>(home: Option<&Path>, f: impl FnOnce() -> R) -> R {
        let _guard = match home {
            Some(home) => TestEnvVarGuard::set("HOME", home),
            None => TestEnvVarGuard::unset("HOME"),
        };
        f()
    }

    #[test]
    fn resolve_pi_sessions_dir_prefers_override() {
        let temp = TempDir::new().unwrap();
        let override_dir = temp.path().join("custom/pi/sessions");
        std::fs::create_dir_all(&override_dir).unwrap();

        let resolved = with_home(None, || {
            resolve_pi_sessions_dir(Some(override_dir.clone())).unwrap()
        });

        assert_eq!(resolved, override_dir);
    }

    #[test]
    fn resolve_pi_sessions_dir_uses_home_default_path() {
        let home = TempDir::new().unwrap();
        let expected = home.path().join(".pi/agent/sessions");
        std::fs::create_dir_all(&expected).unwrap();

        let resolved = with_home(Some(home.path()), || resolve_pi_sessions_dir(None).unwrap());

        assert_eq!(resolved, expected);
    }

    #[test]
    fn resolve_pi_sessions_dir_errors_when_home_is_missing() {
        let error = with_home(None, || resolve_pi_sessions_dir(None).unwrap_err());

        assert!(
            error.to_string().contains("HOME is not set"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn resolve_pi_sessions_dir_errors_when_override_is_missing() {
        let temp = TempDir::new().unwrap();
        let missing = temp.path().join("missing");

        let error = resolve_pi_sessions_dir(Some(missing.clone())).unwrap_err();

        assert!(
            error.to_string().contains("does not exist"),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains(&missing.display().to_string()));
    }

    #[test]
    fn resolve_pi_sessions_dir_errors_when_override_is_file() {
        let temp = TempDir::new().unwrap();
        let file = temp.path().join("sessions.jsonl");
        std::fs::write(&file, "[]").unwrap();

        let error = resolve_pi_sessions_dir(Some(file.clone())).unwrap_err();

        assert!(
            error.to_string().contains("is not a directory"),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains(&file.display().to_string()));
    }

    #[test]
    fn with_home_restores_original_value() {
        let original = env::var_os("HOME");
        let temp = TempDir::new().unwrap();

        with_home(Some(temp.path()), || {
            assert_eq!(env::var_os("HOME"), Some(OsString::from(temp.path())));
        });

        assert_eq!(env::var_os("HOME"), original);
    }

    #[test]
    fn parse_date_timezone_accepts_supported_values_case_insensitively() {
        assert_eq!(parse_date_timezone("local").unwrap(), DateTimezone::Local);
        assert_eq!(parse_date_timezone("UTC").unwrap(), DateTimezone::Utc);
    }

    #[test]
    fn parse_date_timezone_rejects_invalid_values() {
        let error = parse_date_timezone("pst").unwrap_err();

        assert!(
            error.to_string().contains("Invalid timezone"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn cli_parses_nested_pi_cost_command() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "pi",
            "cost",
            "--dir",
            "logs/pi",
            "--timezone",
            "utc",
            "--conversations",
            "--tokens",
            "--start-time",
            "2025-01-01",
            "--end-time",
            "2025-01-02",
        ])
        .unwrap();

        match cli.command {
            Command::Pi {
                subcommand: PiCommand::Cost { dir, cost_args },
            } => {
                assert_eq!(dir, Some(PathBuf::from("logs/pi")));
                assert_eq!(cost_args.timezone, "utc");
                assert!(cost_args.conversations);
                assert!(cost_args.tokens);
                assert_eq!(cost_args.start_time.as_deref(), Some("2025-01-01"));
                assert_eq!(cost_args.end_time.as_deref(), Some("2025-01-02"));
            }
            other => panic!("expected nested pi cost command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_graphs_claude_command() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "graphs",
            "claude",
            "--dir",
            "logs/api",
            "--timezone",
            "utc",
            "--tokens",
        ])
        .unwrap();

        match cli.command {
            Command::Graphs {
                subcommand: GraphsCommand::Claude { dir, cost_args },
            } => {
                assert_eq!(dir, Some(PathBuf::from("logs/api")));
                assert_eq!(cost_args.timezone, "utc");
                assert!(cost_args.tokens);
                assert!(!cost_args.conversations);
            }
            other => panic!("expected graphs claude command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_graphs_pi_command() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "graphs",
            "pi",
            "--dir",
            "logs/pi",
            "--conversations",
        ])
        .unwrap();

        match cli.command {
            Command::Graphs {
                subcommand: GraphsCommand::Pi { dir, cost_args },
            } => {
                assert_eq!(dir, Some(PathBuf::from("logs/pi")));
                assert!(cost_args.conversations);
                assert!(!cost_args.tokens);
            }
            other => panic!("expected graphs pi command, got {other:?}"),
        }
    }

    #[test]
    fn resolve_claude_logs_dir_prefers_override() {
        let temp = TempDir::new().unwrap();
        let override_dir = temp.path().join("custom/claude/logs");
        std::fs::create_dir_all(&override_dir).unwrap();

        let resolved = with_home(None, || {
            resolve_claude_logs_dir(Some(override_dir.clone())).unwrap()
        });

        assert_eq!(resolved, override_dir);
    }

    #[test]
    fn resolve_claude_logs_dir_uses_home_default_path() {
        let home = TempDir::new().unwrap();
        let expected = home.path().join(".claude/projects");
        std::fs::create_dir_all(&expected).unwrap();

        let resolved = with_home(Some(home.path()), || resolve_claude_logs_dir(None).unwrap());

        assert_eq!(resolved, expected);
    }

    #[test]
    fn resolve_claude_logs_dir_errors_when_home_is_missing() {
        let error = with_home(None, || resolve_claude_logs_dir(None).unwrap_err());

        assert!(
            error.to_string().contains("HOME is not set"),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn resolve_claude_logs_dir_errors_when_default_is_missing() {
        let home = TempDir::new().unwrap();
        let expected = home.path().join(".claude/projects");

        let error = with_home(Some(home.path()), || {
            resolve_claude_logs_dir(None).unwrap_err()
        });

        assert!(
            error.to_string().contains("does not exist"),
            "unexpected error: {error}"
        );
        assert!(
            error.to_string().contains(&expected.display().to_string()),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn resolve_claude_logs_dir_errors_when_override_is_missing() {
        let temp = TempDir::new().unwrap();
        let missing = temp.path().join("missing");

        let error = resolve_claude_logs_dir(Some(missing.clone())).unwrap_err();

        assert!(
            error.to_string().contains("does not exist"),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains(&missing.display().to_string()));
    }

    #[test]
    fn resolve_claude_logs_dir_errors_when_override_is_file() {
        let temp = TempDir::new().unwrap();
        let file = temp.path().join("history.jsonl");
        std::fs::write(&file, "[]").unwrap();

        let error = resolve_claude_logs_dir(Some(file.clone())).unwrap_err();

        assert!(
            error.to_string().contains("is not a directory"),
            "unexpected error: {error}"
        );
        assert!(error.to_string().contains(&file.display().to_string()));
    }

    #[test]
    fn cli_parses_api_pricing_without_dir() {
        let cli = Cli::try_parse_from(["moriarty", "api-pricing"]).unwrap();

        match cli.command {
            Command::ApiPricing { dir, .. } => {
                assert_eq!(dir, None);
            }
            other => panic!("expected api-pricing command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_api_pricing_with_dir() {
        let cli = Cli::try_parse_from(["moriarty", "api-pricing", "--dir", "logs/api"]).unwrap();

        match cli.command {
            Command::ApiPricing { dir, .. } => {
                assert_eq!(dir, Some(PathBuf::from("logs/api")));
            }
            other => panic!("expected api-pricing command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_graphs_claude_without_dir() {
        let cli = Cli::try_parse_from(["moriarty", "graphs", "claude"]).unwrap();

        match cli.command {
            Command::Graphs {
                subcommand: GraphsCommand::Claude { dir, .. },
            } => {
                assert_eq!(dir, None);
            }
            other => panic!("expected graphs claude command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_hooks_report_with_timezone() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "hooks",
            "report",
            "--timezone",
            "utc",
            "--start-time",
            "2026-01-01",
            "--tool",
            "Bash",
        ])
        .unwrap();

        match cli.command {
            Command::Hooks {
                subcommand: HooksCommand::Report(args),
            } => {
                assert_eq!(args.timezone, "utc");
                assert_eq!(args.start_time.as_deref(), Some("2026-01-01"));
                assert_eq!(args.tool.as_deref(), Some("Bash"));
            }
            other => panic!("expected hooks report command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_rules_report_defaults() {
        let cli = Cli::try_parse_from(["moriarty", "rules", "report"]).unwrap();

        match cli.command {
            Command::Rules {
                subcommand:
                    RulesCommand::Report {
                        dir,
                        start_time,
                        end_time,
                        timezone,
                        directories,
                        current_rules,
                    },
            } => {
                assert_eq!(dir, None);
                assert_eq!(start_time, None);
                assert_eq!(end_time, None);
                assert_eq!(timezone, "local");
                assert!(!directories);
                assert!(!current_rules);
            }
            other => panic!("expected rules report command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_rules_report_flags() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "rules",
            "report",
            "--dir",
            "logs/hooks",
            "--start-time",
            "2026-01-01",
            "--end-time",
            "2026-02-01",
            "--timezone",
            "utc",
            "--directories",
            "--current-rules",
        ])
        .unwrap();

        match cli.command {
            Command::Rules {
                subcommand:
                    RulesCommand::Report {
                        dir,
                        start_time,
                        end_time,
                        timezone,
                        directories,
                        current_rules,
                    },
            } => {
                assert_eq!(dir, Some(PathBuf::from("logs/hooks")));
                assert_eq!(start_time.as_deref(), Some("2026-01-01"));
                assert_eq!(end_time.as_deref(), Some("2026-02-01"));
                assert_eq!(timezone, "utc");
                assert!(directories);
                assert!(current_rules);
            }
            other => panic!("expected rules report command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_rules_suggest_with_timezone() {
        use crate::rules::MatchMode;

        let cli = Cli::try_parse_from([
            "moriarty",
            "rules",
            "suggest",
            "--timezone",
            "utc",
            "--start-time",
            "2026-01-01",
            "--match",
            "prefix",
        ])
        .unwrap();

        match cli.command {
            Command::Rules {
                subcommand:
                    RulesCommand::Suggest {
                        timezone,
                        start_time,
                        match_mode,
                        ..
                    },
            } => {
                assert_eq!(timezone, "utc");
                assert_eq!(start_time.as_deref(), Some("2026-01-01"));
                assert_eq!(match_mode, MatchMode::Prefix);
            }
            other => panic!("expected rules suggest command, got {other:?}"),
        }
    }

    #[test]
    fn cli_selects_suggest_outcome() {
        for (args, expected) in [
            (vec![], None),
            (vec!["--result", "ask"], Some(PreToolResult::Ask)),
            (
                vec!["--result", "passthrough"],
                Some(PreToolResult::Passthrough),
            ),
        ] {
            let cli = Cli::try_parse_from(["moriarty", "rules", "suggest"].into_iter().chain(args))
                .unwrap();
            let Command::Rules {
                subcommand: RulesCommand::Suggest { result, .. },
            } = cli.command
            else {
                panic!("expected suggest")
            };
            assert_eq!(result, expected);
        }
    }

    #[test]
    fn cli_parses_allow_redirect_suggestion_action() {
        use crate::rules::SuggestAction;

        let cli = Cli::try_parse_from([
            "moriarty",
            "rules",
            "suggest",
            "--action",
            "allow-redirect",
            "--match",
            "exact",
        ])
        .unwrap();
        match cli.command {
            Command::Rules {
                subcommand: RulesCommand::Suggest { action, .. },
            } => assert_eq!(action, Some(SuggestAction::AllowRedirect)),
            other => panic!("expected rules suggest command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_rules_replay_with_timezone() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "rules",
            "replay",
            "--timezone",
            "utc",
            "--end-time",
            "2026-06-01",
        ])
        .unwrap();

        match cli.command {
            Command::Rules {
                subcommand:
                    RulesCommand::Replay {
                        timezone, end_time, ..
                    },
            } => {
                assert_eq!(timezone, "utc");
                assert_eq!(end_time.as_deref(), Some("2026-06-01"));
            }
            other => panic!("expected rules replay command, got {other:?}"),
        }
    }

    #[track_caller]
    fn assert_last_days_parsed(cost_args: &super::CostCommandArgs) {
        assert_eq!(cost_args.last_days, Some(7));
        assert_eq!(cost_args.timezone, "utc");
    }

    #[test]
    fn cli_parses_last_days_for_api_pricing() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "api-pricing",
            "--last-days",
            "7",
            "--timezone",
            "utc",
        ])
        .unwrap();

        match cli.command {
            Command::ApiPricing { cost_args, .. } => assert_last_days_parsed(&cost_args),
            other => panic!("expected api-pricing command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_last_days_for_pi_cost() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "pi",
            "cost",
            "--last-days",
            "7",
            "--timezone",
            "utc",
        ])
        .unwrap();

        match cli.command {
            Command::Pi {
                subcommand: PiCommand::Cost { cost_args, .. },
            } => assert_last_days_parsed(&cost_args),
            other => panic!("expected pi cost command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_last_days_for_graphs_claude() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "graphs",
            "claude",
            "--last-days",
            "7",
            "--timezone",
            "utc",
        ])
        .unwrap();

        match cli.command {
            Command::Graphs {
                subcommand: GraphsCommand::Claude { cost_args, .. },
            } => assert_last_days_parsed(&cost_args),
            other => panic!("expected graphs claude command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_last_days_for_graphs_pi() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "graphs",
            "pi",
            "--last-days",
            "7",
            "--timezone",
            "utc",
        ])
        .unwrap();

        match cli.command {
            Command::Graphs {
                subcommand: GraphsCommand::Pi { cost_args, .. },
            } => assert_last_days_parsed(&cost_args),
            other => panic!("expected graphs pi command, got {other:?}"),
        }
    }

    #[test]
    fn cli_allows_last_days_with_end_time() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "api-pricing",
            "--last-days",
            "7",
            "--end-time",
            "2099-01-01",
        ])
        .unwrap();

        match cli.command {
            Command::ApiPricing { cost_args, .. } => {
                assert_eq!(cost_args.last_days, Some(7));
                assert_eq!(cost_args.end_time.as_deref(), Some("2099-01-01"));
            }
            other => panic!("expected api-pricing command, got {other:?}"),
        }
    }

    #[test]
    fn cli_rejects_last_days_with_start_time() {
        let error = Cli::try_parse_from([
            "moriarty",
            "api-pricing",
            "--last-days",
            "7",
            "--start-time",
            "2025-01-01",
        ])
        .unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn cli_parses_rule_suite_options_and_requires_paths() {
        let cli = Cli::try_parse_from([
            "moriarty",
            "test",
            "rules",
            "suite.toml",
            "--config",
            "policy.toml",
            "--cwd",
            "project",
            "--json",
        ])
        .unwrap();
        match cli.command {
            Command::Test {
                subcommand:
                    TestCommand::Rules {
                        suite,
                        config,
                        cwd,
                        json,
                    },
            } => {
                assert_eq!(suite, PathBuf::from("suite.toml"));
                assert_eq!(config, PathBuf::from("policy.toml"));
                assert_eq!(cwd, Some(PathBuf::from("project")));
                assert!(json);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn cli_wires_permission_mode_into_bash_rule_tests() {
        let cli = Cli::try_parse_from(["moriarty", "test", "bash-rules", "ls", "--mode", "plan"])
            .unwrap();
        match cli.command {
            Command::Test {
                subcommand: TestCommand::BashRules { mode, .. },
            } => assert_eq!(mode, Some(PermissionMode::Plan)),
            other => panic!("unexpected command: {other:?}"),
        }

        let cli = Cli::try_parse_from(["moriarty", "test", "bash-rules", "ls", "--mode", "manual"])
            .unwrap();
        assert!(matches!(
            cli.command,
            Command::Test {
                subcommand: TestCommand::BashRules {
                    mode: Some(PermissionMode::Custom(_)),
                    ..
                }
            }
        ));
    }

    #[test]
    fn cli_rejects_flat_pi_cost_spelling() {
        let error = Cli::try_parse_from(["moriarty", "pi-cost"]).unwrap_err();

        assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
    }
}
