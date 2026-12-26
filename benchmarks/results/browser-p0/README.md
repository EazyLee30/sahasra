# Browser P0 and concurrent Hands on Apple M5

This run exercised a local release build based on [#84](https://github.com/EazyLee30/sahasra/pull/84), with changes after `de9a169f4a2b5d2df5485c2eab90ca0f1ec47991`. Both builds report version 1.3.4. Use the CLI and daemon SHA-256 values in [the run summary](summary.json) to distinguish them.

Chrome 159.0.8154.112 ran headless with disposable profiles on macOS, Apple M5, 10 cores, 24 GiB and Bun 1.3.11. Fixtures used loopback servers. The measurements cover the browser and MCP stack. They exclude model inference, remote sites and human decision time.

## Five active Hands

All three targets passed in both connection modes across three daemon starts. Times measure the group through its last response. P50 and P95 use linear interpolation over all measured groups. A separate check counts errors and late effects even if the page eventually looks correct.

| Workload | Groups per mode | Shared MCP P50 / P95 (ms) | Separate MCP P50 / P95 (ms) | Required P95 (ms) |
| --- | ---: | ---: | ---: | ---: |
| Read B while A waits 125 ms | 36 | 11.56 / 14.84 | 10.43 / 14.63 | < 20 |
| Five fills, clicks and returned diffs | 102 | 23.67 / 27.54 | 24.11 / 28.23 | < 60 |
| Five saves, unique receipts and independent reads | 24 | 214.16 / 230.19 | 217.52 / 234.75 | < 350 |

The default sweep across widths 1, 2 and 5 evaluated 2,088 timed tasks and 96 warmups. All succeeded. The 384 timed saves each produced exactly one POST and one read with the correct value. The fixture delayed every receipt by 120 ms. For the fill-and-click workload the independent full-page check runs outside the timer. For the save workload the readback is inside it.

## The same gate on #84

The original #84 release binaries matched both SHA-256 values from the earlier local review. We ran those binaries with the same runner, Chrome version, default launch settings, widths and trial counts. They failed 510 of 2,088 timed checks. The 478 tasks with timeouts are still in the sample.

With five Hands on a shared connection, 306 of the original 510 fill-and-click calls missed the eight-second deadline. All 510 pages eventually showed the expected result on a later read. The group P95 of 8,003.07 ms is dominated by the client timeout. It cannot establish the time of the underlying click. A blind retry could repeat a completed action. The peer snapshot while another Hand waited had a shared P95 of 133.53 ms on #84 and 14.84 ms on the new build.

## Window scheduling held constant

For a second comparison we applied `--disable-backgrounding-occluded-windows` to the original binary with a test-only Chrome wrapper. The new launcher already supplies this flag. With this adjustment, all 2,088 timed tasks on #84 succeeded. We retained the same three starts and trial counts. This reference was a measurement run without threshold enforcement.

| Shared connection, group P95 | #84 with window flag | New build | Time ratio |
| --- | ---: | ---: | ---: |
| Read B during a wait in A | 133.18 ms | 14.84 ms | 8.97× |
| Five fill-and-click batches | 101.52 ms | 27.54 ms | 3.69× |
| Five saves with readback | 927.46 ms | 230.19 ms | 4.03× |

The original review's separate receipt script pre-created ten Hands and rotated widths 1, 5, 8 and 10 across 24 measured rounds per configuration. Each binary completed 696 measured saves, plus 29 warmups, with no duplicate or incorrect records.

| Original receipt script | #84 P50 / P95 (ms) | New build P50 / P95 (ms) |
| --- | ---: | ---: |
| Five Hands, shared MCP | 906.02 / 931.20 | 219.01 / 231.17 |
| Five Hands, separate MCP | 212.76 / 220.43 | 211.39 / 216.96 |
| Ten Hands, separate MCP | 262.32 / 270.67 | 261.47 / 295.69 |

In this comparison the five-Hand shared P95 improved by a factor of 4.03. The separate-connection measurements show little change at five Hands and a higher P95 at ten. Each variant ran once as a block. The measurements do not establish a speedup for every workload.

## Eight and ten simultaneous Hands

Two extra sweeps each used ten active Hands and varied the number of in-flight MCP requests. Each sweep had 5,868 timed tasks, including 1,104 saved records. All tasks succeeded, including an additional 276 warmups per sweep. Together with the default sweep these runs cover 13,824 measured tasks and 2,592 independently verified saves on the new binaries.

| Shared MCP group P95 | Limit 8 | Limit 12 |
| --- | ---: | ---: |
| Eight fill-and-click batches | 40.23 ms | 32.76 ms |
| Ten fill-and-click batches | 48.89 ms | 36.73 ms |
| Eight saves with readback | 407.19 ms | 264.09 ms |
| Ten saves with readback | 435.63 ms | 279.66 ms |

The default limit of eight reserves one slot for takeover. A ten-page save may queue behind requests waiting for their receipts. On this host, setting `SAHASRA_MAX_HANDS=10` for the daemon and `SAHASRA_MCP_MAX_IN_FLIGHT=12` for the bridge reduced that wait. The resource governor can reduce admission. Latency thresholds apply to the queue and the five-Hand workloads. Larger widths are stress measurements with the same correctness requirements.

## Correctness

- All 14 original page-effect checks passed. Some checks require a blocked or disabled target to receive zero events.
- All [11 P0 contracts](../../../docs/browser-execution.md#p0-acceptance) passed in each of three trials. Fifteen variations per trial gave 45 successful checks. The rollback fixture requires detection of a rejected edit. A separate React fixture checks a retained edit.
- Under the default, one-worker and two-worker settings, every one of the 15 authorized writes matched the page and the server ledger. Seven queued expiries, three queued cancellations and six cross-client admission expiries caused no late writes. Two stale ID requests failed when another client reused the closed Hand's ID as a name.
- The Rust workspace ran 891 tests successfully. All eight tests skipped by the regular command were included in the dedicated 45-test Chromium run. The 25 CDP checks also passed five consecutive runs with eight test threads. The dedicated and repeated runs overlap with the workspace tests.
- The recovery suite exercised disconnects, process loss, a restart, hibernation and engine changes. It checked the recorded prefix and duplicate operation rejection. A third-party system can still require reconciliation after an unknown outcome.

The original 46-case extended review recorded 20 passes on #84. Running its unchanged script on this build yielded 27 passes. Four additional checks require explicit caller choices. The formatted input requests digit comparison, the rollback fixture verifies detection after blur, the stale writer supplies `if_rev`, and the delayed save supplies `expect_text`. With those calls the review passed 31 cases. Every case ran three times. All previously passing cases stayed green.

The remaining 15 scenarios cover ARIA widget actions, unlabelled clickable containers, displacement drags, IME composition, frame targeting and waits, date/time/range/color controls, native multi-select, a self-closing popup, automatic nested scrolling and closed shadow roots. The summary lists the individual test keys.

See [the reproduction commands](../../head-to-head/README.md) for the release build, the scheduling test, both SDKs and the concurrency gate. The timing gate is intended for an idle host. The CI job runs the functional checks separately.
