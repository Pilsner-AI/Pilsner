# Run an experiment

Open the workspace menu and choose **Research & experiments**. A run can
measure a committed input on another connected host without creating a
swarm. Use matching current builds for these steps.

## Measure a committed file

1. Under **Execution host**, select **Current host** or a connected host.
   When switching hosts, select the workspace on that machine. Inputs
   come from its repository.
2. Enter a title and objective, such as “Measure the README size.” Set
   **Baseline** to `HEAD` or a full commit ID and enter `README.md` under
   **Committed input paths**. Uncommitted changes are outside this run.
3. Choose **Current commit** and **Source bytes**. Enter an evaluator
   version, review the time, attempt and artifact limits, and choose
   **Create experiment**. Leave the target blank for manual review.
4. Choose **Launch** and look under **Run ledger** for the measured size,
   candidate commit and evaluator result. If the connection drops, use
   **Retry launch receipt** to check the same launch without starting a
   second run.
5. Enter a **Review reason**, then choose **Keep result** or **Discard
   result**. Keeping records your decision. It does not merge a branch or
   overwrite your working tree.

## Compare alternatives

Choose **Parameter sweep** to try replacements in isolated copies of a
committed file. Enter text that occurs exactly once and up to 12
alternatives, one per line. The original and alternatives share the
attempt's time limit. Review the measured results before choosing a winner.

Where supported, choose a protected Python or Bun evaluator, enter its
committed file and metric, and select which direction is better. The
evaluator must print one finite JSON number. A failed measurement or
unmet target cannot be kept as a passing result.

## Compose a workflow

Use **Schedule experiment** for a recurring run when available. Choose
**Add to swarm** to attach an eligible experiment to an existing workflow,
or **Create swarm from this experiment** to start a new one. Review the
host policy in [Swarms](swarms.md) before running it. Manage a run started
by a swarm from that swarm's controls.
