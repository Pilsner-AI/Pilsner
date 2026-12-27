# Browser compatibility and terminal streaming

The production Chromium export from candidate 181 used isolated Rust host
profiles and an independently installed npm `@getpaseo/server@0.8.0` for
the two historical-host cases. Both complete sidebar specs passed on their
first attempts (eight cases, no skips; `legacy-archive-188.log`). The checks
include the phone layout, delayed multi-host composition, archived search,
keyboard and inline restore, failed lookups, and navigation when the older
host lacks archive or sorting support. The harness now resolves the requested
package even with a Rust fixture binary configured for the other hosts.

The subscribed terminal stress and performance specs passed three cases
(`terminal-channel-189.log`). The client observed 600 keydown and input events
and committed all 600 echoes in each typing workload, including simultaneous
delivery of 1,004 agent stream frames and a separate 263,557-byte diff.
The bulk check delivered 50,000 lines at 1.77 MB/s. Normal typing measured
13.4 ms median and 17.8 ms p95. With persistent worker input the daemon-only
600-key burst measured 131.66 ms p95, down from 528.28 ms in the prior run.
Browser p95 under simultaneous small agent chunks was 814.9 ms. These are
functional delivery results; the under-load latency target remains open.

Raw logs are in the workstation's Pilsner build evidence directory. No live
provider, remote account or physical mobile device participated.

## Recovery and replica writes

The complete creation and owned-subscription specs passed all eleven cases
in `legacy-full-197.log` using a fresh production export. Published hosts
0.2.5, 0.7.2 and 0.8.0 received duplicate keyed requests and one initial
prompt. The 0.2.5 host retained history and terminal access through a browser
reload. The 0.13.0-beta.2 host retained the reading position through pagination.
The 0.2.5 directory had previously omitted the mock provider when the product
version was interpreted as a legacy protocol version. See [protocol](../protocol.md).

With a ten-second agent stream the browser persisted 10 rows, 18,792
serialized characters and zero duplicate writes (`replica-browser-195.log`),
compared with 13 rows and 28,773 characters before the change. Open replies
checkpoint at most three seconds apart while directory updates and completed
replies can bring the next write forward. 144 cache and timeline tests
passed, including continuous output, final settlement and reloading from
the backing store (`replica-unit-195.log`).
