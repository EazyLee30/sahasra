# Browser action outcomes

This suite checks what a loopback page actually receives, separately from performance. It exercises nine actions selected while reproducing browser issues. The results describe these fixtures and commands only. They do not estimate the reliability of an entire browser tool.

Use the direct binary setup in the [comparison guide](README.md). Run from the repository root.

```sh
bun run benchmarks/head-to-head/outcomes.ts --output /tmp/browser-outcomes.json
```

Use `--sahasra-only` to check a locally built CLI and daemon. Point `SAHASRA_BIN` and `SAHASRAD_BIN` at those binaries. Build and report the exact commit alongside the JSON, especially when comparing unreleased builds that share a version string.

[Results on the installed release and a source build](../results/v1.3.4/action-outcomes.md) include the observations recorded for every action.

For a regression check, add `--require-pass`. The runner writes all observations first, lists failed actions on stderr and exits with status 1 if any action failed. Without this flag, a completed comparison exits successfully even when some actions failed.

```sh
bun run benchmarks/head-to-head/outcomes.ts --sahasra-only --require-pass
```

## Method

Each tool gets an isolated browser and the same Chrome executable. Every action starts with a fresh local page. A per-navigation URL keeps late events from a prior page out of the result. The page reports its own DOM state to the fixture server, which checks the starting state and waits for two fresh reports after the tool call completes. The suite does not send JavaScript evaluation commands to any tool. Tools resolve references from their own accessibility snapshots. Shift+Tab starts in an already focused input.

| Task | Required observation |
| --- | --- |
| Hover | A pointer entry over the target with no click |
| Click | One click on a button containing a child span |
| Fill | An input holding `old` becomes exactly `NEW` |
| Clear | The same nonempty input becomes empty |
| Select | The selected option changes from red to green |
| Shift+Tab | A shifted Tab keydown and focus on the previous control |
| Double click | Two clicks and exactly one double-click event |
| Covered | The tool reports that the action is blocked, and the overlay and button both receive zero clicks |
| Disabled | The tool reports that the control is blocked and no click is delivered |

For text replacement we use Sahasra `fill`, Playwright MCP `browser_type`, Chrome DevTools MCP `fill` and agent-browser `fill`. Clear uses an explicit clear action when available or an empty replacement string. A normal tool response with no requested effect fails. A blocked case requires both zero clicks and an actionability error. Transport errors, missing references and unrelated rejections never count as a pass. The runner aborts for bad initialization, missing fixture reports or mismatched viewports. It records failed actions as data so every tool can complete the suite.

The JSON contains only versions, the measured viewport and per-case observations. A failure can depend on the command mapping, renderer version or page structure. Re-run against the same browser and inspect the recorded state before attributing the result to a general engine limitation.
