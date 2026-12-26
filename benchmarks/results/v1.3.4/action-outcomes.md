# Did the requested action happen?

Sahasra 1.3.4 passed **3 of 9** selected regression cases. The integrated source build passed **9 of 9**, as did the other three tools. These cases were chosen while debugging specific issues, so their totals do not estimate success rates on general browser work.

| Observed behavior | Sahasra 1.3.4 | Candidate | Playwright MCP 0.0.87 | DevTools MCP 1.16.0 | agent-browser 0.45.0 |
| --- | --- | --- | --- | --- | --- |
| Hover | pass | pass | pass | pass | pass |
| Click a button containing a child element | pass | pass | pass | pass | pass |
| Replace populated text | wrong effect | pass | pass | pass | pass |
| Clear populated text | wrong effect | pass | pass | pass | pass |
| Select an option | pass | pass | pass | pass | pass |
| Shift+Tab | wrong effect | pass | pass | pass | pass |
| Double-click | rejected | pass | pass | pass | pass |
| Block a covered click | wrong effect | pass | pass | pass | pass |
| Block a disabled click | false success | pass | pass | pass | pass |

## What changed

- The released MCP fill inserted `NEW` before the existing value, giving `NEWold`. Clear left the previous text in place. The candidate sets the field to `NEW` and clears it to an empty string.
- Shift+Tab needs both the shifted key event and focus on the previous control. The release left focus in the field. The candidate also delivered two clicks and one double-click event for the double-click case.
- A click on the covered button reached its overlay on the release. Clicking the disabled button returned success with no effect. In both cases the candidate reported a blocked action without any click reaching the page.

## Method and raw observations

The [runner at `432e6e310446`](https://github.com/EazyLee30/sahasra/commit/432e6e310446ce623b7ebf53fd740becb818c18e) opened a fresh local page per case in Chrome 159.0.8154.58, measured at 1280 × 713 CSS pixels on macOS arm64. The page reported the resulting values, event counts and focus to a loopback fixture, independently of tool replies. The two blocked cases require a rejection and zero unintended clicks. Each cell records one observed run.

- [Release and competitor observations](outcomes-release.json) use the installed [1.3.4 release](https://github.com/EazyLee30/sahasra/releases/tag/v1.3.4).
- [Candidate observations](outcomes-candidate.json) use the CLI and daemon built from [`ee8d11460b5e`](https://github.com/EazyLee30/sahasra/commit/ee8d11460b5e80116365d9f9dd94708abf6e3218) on [#70](https://github.com/EazyLee30/sahasra/pull/70). This build retains the version string 1.3.4. Its dev profile is suitable for checking behavior only. The published performance results use the installed release exclusively.

See the [fixture and repeat instructions](../../head-to-head/outcomes.md) for the command mappings and required page observations. Setting both `SAHASRA_BIN` and `SAHASRAD_BIN` avoids unintentionally mixing the installed release with a development build.
