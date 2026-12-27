# Diff scrolling on the web

All four Chromium cases in `diff-performance.spec.ts` passed without retries
or skips in `diff-browser-199.log`. The profiling export used sixfold CPU
slowdown and the original frame, DOM and React limits.

- With 2,000 files the median was 39.1 ms and p95 was 70.3 ms. At most
  48 header controls and two sticky canvases were mounted. No sampled header
  was blank.
- With two files of 1,200 lines the measured unified passes were 40.3 and
  41.3 ms median, 45.7 and 73.3 ms p95. The full instrumented sweep had six
  React commits and zero inserted or removed elements. Wrapped and split
  modes passed the same limits and the stable-render pixel comparisons.
- Review opening and wrap toggling passed. The focused layout, paint,
  cache and hit-testing suites passed 58 tests (`diff-unit-198.log`).

The web surface retains at most eight header controls without windowing.
For longer file lists it looks up the visible range by binary search. A
scroll through already measured text no longer rebuilds the document when
the interactive file set is unchanged. Syntax bands use the measured
grapheme advances in source order and keep the complete shaped text.

This checks the diff workload on Linux Chromium, not mobile frame rates
or the long-transcript qualification.
