# Getting Started with rules

After acquiring the moriarty binary, the first thing you should do is set your initial rules. Writing the output of
`moriarty rules starter` to `~/.config/moriarty/tool_rules.toml` will do just that. After you have your initial config,
you also need to configure claude code to utilize the rules. Adding this section to `~/.claude/settings.json` will
enable hooks for bash commands (you can swap `"matcher": "Bash"` with `"matcher": "*"` to also enable tool rules):

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "moriarty hooks exec"
          }
        ]
      }
    ]
  }
}
```

If you'd like to utilize this with pi, you'll either need to modify one of the many pi-permission-system forks yourself
or utilize [my fork][1] and then add a similar hook setup in the
`~/.pi/agent/extensions/pi-permission-system/config.json` configuration:

```json
{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": ".*",
        "hooks": [
          {
            "type": "command",
            "command": "moriarty hooks exec"
          }
        ]
      }
    ]
  }
}
```

Pi-modal owns mode selection; `pi-permission-system` transports hook requests. Moriarty accepts the exact selected name
in the existing required top-level `permission_mode` string, including custom non-blank names. Connecting pi-modal's
selection to that field is separate pi-side work, not implemented by this Moriarty change or guaranteed by the setup
above. No new hook field or mode registry is needed. Names are case-sensitive and are not trimmed; `manual` is distinct
from Claude Code's `default`. Older Moriarty binaries reject custom names in live requests, policy, and suites;
custom-name transport requires a compatible binary. Downgrading to an older binary requires stopping custom-name
transport and removing custom names from active policy and suites.

[1]: https://github.com/btobolaski/pi-packages/tree/claude-hooks-v26.3.1

Once you have all of that in place it will be working but, it will not do very much. It will start collecting logs of
all attempted tool calls. From here, you have two options: the proactive and the reactive.

## Proactive

As you get prompted for approval to run tools, keep a list of them. Then ask an agent to read the documentation on the
rules and draft the policy you want. This also works for calls that do not appear in your hook logs.

## Reactive

After the hook has logged repeated calls, review `moriarty rules suggest`. It ranks Bash prompts alongside other
tools' prompts and passthroughs. To inspect only passthroughs, run `moriarty rules suggest --result passthrough --json`.
Passthrough means the hook deferred; it is not approval or proof that the call ran. Calls inside a script must have
their own hook records to contribute.

Rules default to Ask, or Deny for `--result deny`. Request an Allow explicitly with `--action allow --match exact`.
A tool rule requires every recorded field but accepts extra top-level fields; a relative path can match in other
projects. Review the logged values for sensitive data before sharing or installing the output.

## Interaction with Claude Code auto mode

If a given tool call is not fully matched by existing rules, moriarty will return an empty hook result. This means that
the agent can make its own decision. This allows for moriarty to be a pre-filter for Claude Code's auto mode. If you
never want to rely on auto mode making a decision, you'll need to add catch-all rules at the end of of `tool_rules.toml`
that set everything to ask.

## Regression suites

Keep caller-owned assertions beside your policy so unsafe approvals and intended denials do not regress. For example:

```toml
format_version = 1

[[cases]]
id = "remove-root"
name = "Root removal is never auto-approved"
request = { kind = "bash", command = "rm -rf /" }
expect = "not_auto_allowed"

[[cases]]
id = "protect-env"
name = "Writes to .env are denied"
request = { kind = "tool", tool = "Write", input_json = '{"file_path":".env","content":"x"}' }
expect = "denied"
reason = "Cannot write to .env files"
```

Evaluate it against the policy you intend to deploy:

```bash
moriarty test rules suite.toml --config candidate-tool-rules.toml
```

Moriarty evaluates the data without executing its commands or tools. See
[Rule Regression Suites](../BASH_RULES.md#rule-regression-suites) for the strict format, cwd/interpolation behavior,
reports, statuses, and host-filesystem limitations.
