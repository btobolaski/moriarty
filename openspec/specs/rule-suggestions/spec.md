# rule-suggestions Specification

## Purpose

Help operators turn repeated tool calls in hook logs into reviewable permission rules without confusing tool arguments with Bash commands.

## Requirements

### Requirement: Select evidence by tool and recorded outcome

`rules suggest` SHALL consider completed PreToolUse records. Without `--result`, it SHALL select Bash `ask` records and non-Bash `ask` and `passthrough` records. With an explicit result it SHALL select only that outcome for either kind. The existing log directory, time, rule-set hash, missing-cwd exclusion and scope reporting SHALL apply to this selection.

#### Scenario: Discover coverage gaps without extra flags

- **WHEN** a log contains repeated Bash `ask`, Bash `passthrough`, Read `ask` and MCP tool `passthrough` calls with eligible inputs and no active Allows
- **THEN** the default result selection includes all but the Bash `passthrough` calls
- **AND** `--result ask` includes neither kind of `passthrough` while `--result passthrough` selects only `passthrough`

#### Scenario: Exclusion counts reflect the selected history

- **WHEN** an otherwise selected tool event is excluded by the active hash filter and another in-scope tool event lacks cwd
- **THEN** neither contributes to a rule and the existing scope report accounts for those exclusions; the row with no recorded cwd is counted once, before locality evaluation
- **AND** events outside the time, tool-domain or outcome selection do not inflate the hash skip counts

### Requirement: Match the recorded tool and all observed fields

Each non-Bash rule SHALL name the recorded tool and require a typed `Equals` for every top-level field, preserving nested values, raw paths and array order. Moriarty SHALL NOT infer calls from scripts or emit wildcard, condition-free or `Bash` tool rules. Only candidates whose generated TOML loads as `UserConfig` with all typed `Equals` values intact SHALL be eligible for TOML or JSON output. Ineligible candidates SHALL be excluded before `--limit`.

#### Scenario: Nested MCP arguments retain their types

- **WHEN** `mcp__project__inspect` is recorded with `{"query":{"paths":["src"],"strict":true},"limit":2}`
- **THEN** its rule requires equality on both `query` and `limit`; changing `true` to `"true"`, removing `limit`, or changing the nested object prevents a match
- **AND** adding a different top-level field to the original call still matches, as in handwritten tool rules

#### Scenario: Incomplete evidence cannot become broader policy

- **WHEN** the tool name is empty or `*`, or the input is truncated, malformed, non-object, `{}`, or contains a value such as nested `null` that TOML cannot preserve
- **THEN** no rule is emitted for that input, rather than omitting conditions, coercing the value, or emitting a tool-name-only rule
- **AND** valid candidates in the same run are still available

#### Scenario: An unloadable rule does not consume the last slot

- **WHEN** the most frequent candidate contains nested arrays that render to TOML but exceed Moriarty's configuration reader nesting limit, a less frequent candidate is eligible, and `--limit 1` is used
- **THEN** both the TOML and JSON runs emit only the eligible candidate, with its typed `Equals` values unchanged

### Requirement: Preserve the action and matching boundaries

Tool actions SHALL default to Ask (Deny for `--result deny`); explicit Ask, Deny and Allow SHALL use their native actions. Allow SHALL require `--match exact`. Prefix and fuzzy SHALL generalize Bash only; `allow-redirect` SHALL remain Bash-only and exact-only. Rows already allowed by active tool policy at the recorded cwd/mode, or whose required locality check cannot use a deleted cwd, SHALL NOT contribute. Other evaluator errors SHALL propagate.

#### Scenario: Explicitly request an Allow

- **WHEN** the operator requests `--action allow --match exact` for a repeated eligible non-Bash input not already allowed
- **THEN** the suggested Allow requires all observed fields but does not reject extra top-level fields
- **AND** `--action allow --match fuzzy` is rejected before reading logs, rather than generating a broader rule

#### Scenario: Use a Bash-specific matching option with mixed logs

- **WHEN** `--match prefix` or `--match fuzzy` is used with an Ask or Deny action
- **THEN** Bash candidates retain their existing matching semantics and non-Bash rules still require every observed field
- **AND** a separate `--action allow-redirect --match exact` run yields only existing Bash redirect-target suggestions

#### Scenario: Active coverage takes precedence over historical outcomes

- **WHEN** `--all-rules` selects historical prompts for the same tool input in two modes and the current first eligible tool rule allows it in only one mode
- **THEN** only events from the other mode count toward the tool suggestion and its mode scope

#### Scenario: A deleted worktree affects only rows that need locality

- **WHEN** an `allow_local` rule in the active configuration requires checking a deleted worktree for a row representing three events, and an unrelated tool in that same recorded cwd qualifies without locality evaluation
- **THEN** the first row is neither an Allow nor a coverage gap and contributes neither count nor modes; the scope note reports three events excluded for the unavailable directory (TOML comment; JSON stderr)
- **AND** the unrelated suggestion is emitted without checking whether its cwd exists

### Requirement: Rank the combined candidates once

Suggestions SHALL sum event counts per tool name and typed input, independent of object key order. Modes SHALL follow `permission-mode-policy`. `--min-count` SHALL apply to group counts and `--limit` to the combined ranking by descending count. Ties SHALL retain Bash order, place Bash before tools, then order tools by literal name and key-sorted JSON input text.

#### Scenario: Merge before filtering

- **WHEN** the same input is recorded once as `ask` in `plan` and once as `passthrough` in `review-only`, with different key order, and the default `--min-count 2` applies
- **THEN** a single tool candidate qualifies with count 2

#### Scenario: A tool and a Bash command compete for one slot

- **WHEN** an eligible tool candidate has count 3, a Bash candidate has count 2, there are no others, and `--limit 1` is used
- **THEN** only the tool candidate is emitted

### Requirement: Emit reusable policy in both formats

TOML output SHALL place selected rules in `[[tool_rules]]` or `[[bash_rules]]` in a parseable Moriarty configuration. JSON stdout SHALL remain a single ranked array with unchanged Bash entries (`rule`, `count`, `observed_commands`); tool entries SHALL contain `rule` and `count`, with `rule.tool` identifying the tool and `rule.conditions` carrying its evidence. Scope and warning messages SHALL NOT enter JSON stdout.

#### Scenario: Review a mixed run

- **WHEN** a Bash and a non-Bash candidate both qualify
- **THEN** TOML can be loaded with both native rule types intact, and JSON identifies the tool row without inventing an observed Bash command or repeating its sensitive argument values in an evidence field
- **AND** the operator is warned that tool conditions may contain sensitive logged data and that extra top-level keys are not constrained
