# Proposal

## Why

`moriarty rules suggest` helps an operator turn repeated Bash prompts into policy, but ignores other tool calls in the same hook logs. As pi agents use built-in and MCP tools through codemode, operators have to write those rules by hand or keep approving the same calls.

## What Changes

- Include non-Bash tools alongside Bash in `rules suggest`. Without `--result`, retain the established `ask` filter for Bash so Bash outcome selection stays the same. For other tools, mine both `ask` and `passthrough` to include calls that have no matching tool rule. An explicit result still selects only that outcome.
- Suggest one native tool rule per exact recorded tool name and distinct, nonempty, representable input object. Require a typed `Equals` condition for **every** observed top-level field. Skip the input rather than dropping a field or suggesting a blanket rule.
- Default to Ask, or Deny for `--result deny`. Support explicit tool Allows only with `--match exact`. These match observed fields, **not** the entire object: additional top-level fields are permitted. Values may include sensitive content and must be reviewed before sharing or installing output.
- Apply the existing count, limit, history and mode controls to the combined candidates. Emit paste-ready TOML with native Bash and tool rules.
- **BREAKING for Bash-only JSON consumers:** `--json` can return tool rows without `observed_commands`. Check for `rule.tool` before reading Bash-specific fields. Existing Bash rows retain their shape.

## Capabilities

### New Capabilities

- `rule-suggestions`: Mining recorded tool calls into reviewable permission rules alongside existing Bash suggestions.

### Modified Capabilities

None. The existing permission-mode and Bash path-alias requirements apply unchanged.

## Impact

The `rules suggest` CLI, its hook-report selection, suggestion builders and renderers, their tests, and the rules documentation change. No new dependency, hook or log format, rule syntax, replay support, change to live authorization, or automatic installation. Only independently logged tool calls are evidence; Moriarty does not inspect codemode scripts to infer calls.
