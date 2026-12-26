# Browser action outcomes

This suite checks what a loopback page actually receives, separately from performance. It exercises nine actions selected while reproducing browser issues. The results describe these fixtures and commands only. They do not estimate the reliability of an entire browser tool.

Use the direct binary setup in the [comparison guide](README.md). Run from the repository root.

```sh
bun run benchmarks/head-to-head/outcomes.ts --output /tmp/browser-outcomes.json
```

Use `--sahasra-only` to check a locally built CLI and daemon. Point `SAHASRA_BIN` and `SAHASRAD_BIN` at those binaries. Build and report the exact commit alongside the JSON, especially when comparing unreleased builds that share a version string.

The [14-case comparison](../results/browser-integration/README.md) includes the installed release, a source build and three other tools. The [original nine-case comparison](../results/v1.3.4/action-outcomes.md) used the earlier blocked-action criteria.

For a regression check, add `--require-pass`. The runner writes all observations first, lists failed actions on stderr and exits with status 1 if any action failed. Without this flag, a completed comparison exits successfully even when some actions failed.

```sh
bun run benchmarks/head-to-head/outcomes.ts --sahasra-only --require-pass
```

## Method

Each tool gets an isolated browser and the same Chrome executable. Every action starts with a fresh local page. A per-navigation URL keeps late events from a prior page out of the result. The page reports its own DOM state to the fixture server, which waits for two fresh reports after snapshot setup and another two after the tool call completes. A dirty starting state aborts the trial. The suite does not send JavaScript evaluation commands to any tool. Tools resolve references from their own accessibility snapshots. Shift+Tab starts in an already focused input.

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

For text replacement we use Sahasra `fill`, Playwright MCP `browser_type`, Chrome DevTools MCP `fill` and agent-browser `fill`. Clear uses an explicit clear action when available or an empty replacement string. A normal tool response with no requested effect fails. Blocked clicks need zero clicks and an explicit tool error identifying pointer interception or a disabled target, as appropriate. The runner classifies only tool responses and normal CLI failures. Transport timeouts, process failures, stale stderr, missing references and unrelated rejections cannot earn a pass. A generic interactivity timeout is recorded as a rejection even when the target remains unchanged. The runner aborts for bad initialization, missing fixture reports or mismatched viewports. It records failed actions as data so every tool can complete the suite.

The JSON records the time, versions, viewport and per-case observations. A rejected operation includes a short category of evidence. The report does not reproduce raw stderr. A failure can depend on the command mapping, renderer version or page structure. Re-run against the same browser and inspect the recorded state before attributing the result to a general engine limitation.

## Five target checks

Use `--targeting` for a separate set of difficult controls. The original nine cases remain the default. Both modes accept `--sahasra-only` and `--require-pass`.

```sh
bun run benchmarks/head-to-head/outcomes.ts --targeting --output /tmp/targets.json
```

Each tool receives the same snapshot labels, uses its usual hover, fill or select operation and gets a fresh local page per case. The fixture records field values, the selected index, input and change events, and pointer entry on both the overlay and the underlying button.

| Target | Required observation |
| --- | --- |
| Covered hover | A target-specific rejection, with zero mouse entries on the button or its overlay |
| Read-only field | Filling with `NEW` is blocked. The field keeps `old` and receives no edit events |
| Disabled menu | Selecting `green` is blocked. The menu keeps its original selection at index 0 |
| Disabled option group | The menu is enabled but the only `green` option is in a disabled group. It must remain unselected |
| Duplicate values | The first `green` value is disabled and labeled `retired`. The enabled `green` at index 2 is labeled `available`. Select it and deliver both input and change events |

In the first four cases a normal success response fails, even when the page looks unchanged. The error must identify interception for covered hover, non-editability for read-only fill or a disabled control or option for either disabled case. A tool-level timeout can carry that evidence in its call log.

Each adapter gets the string `green` in the last case. Neither label matches it. This deliberately tests selection by value. An adapter supporting only selection by text can reject that request. A correct final index and value with either event missing is recorded as **incomplete events**. An edit event on another control or the disabled duplicate records a wrong effect, even if the final selection looks right. The probe observes DOM events and final state. It cannot detect a transient value change that emits no events.

The original nine fixtures remain available. Older reports used a broader definition of blocked actions. Compare scores using the same runner revision.
