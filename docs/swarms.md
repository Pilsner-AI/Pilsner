# Direct a swarm

Open the workspace menu and choose **Swarms**. Use a swarm when one task
depends on another, or when several agents can work in parallel. For a
single benchmark or comparison, [run an experiment](research.md) directly.

These instructions cover the current source. The beta 4 download can save
a graph and control a run, but it cannot dispatch a step to a paired host.

## Start with one agent

1. Name your swarm. Set the time limit, provider budget and parallelism.
   The defaults are 120 minutes, $50 and 16 parallel steps.
2. Keep **Analyze task** and remove the other example steps. Open **Node
   settings**, select a workspace agent and enter its instructions. Set
   **Provider estimate in cents** to a positive amount within your budget.
   Choose **Manual handoff** instead if a person will supply the result.
3. Choose **Create visual DAG**. Review which providers and hosts the
   workflow may use. Allow the assigned provider. If you pinned the step
   to a specific host, allow that host too. Read the proposed revision,
   then choose **Save policy**.
4. Choose **Run**. Under **Execution and evidence**, check the queued step
   and select **Dispatch agent**. For a manual step, choose **Record manual
   handoff**, describe the result and choose **Save handoff**. If an
   approval is pending, review the requested scope first.
5. Choose **Review evidence**. Add any required artifact with **Submit
   artifact**, then choose **Record evaluation**. Describe what you checked
   and why it passed or failed. A blocking evaluation holds dependent steps.

For a longer workflow, use **Choose prerequisites** to specify which
steps must finish before a step can run. **Move up** and **Move down** change
the display order. Preview the execution graph to check the dependencies.

## Run a measurement on a paired host

Both hosts need paired measurement support. Use an Interact pairing. On
the destination, grant that device Editor access to the workspace where
you [created the experiment](research.md).

1. In the source workspace, choose **Swarms > Add paired measurement node**.
   Select the paired host, check the baseline and add the measurement.
   Set it as a prerequisite for any step that needs its result.
2. Choose **Create visual DAG > Allow workflow hosts**. Review the hosts
   and choose **Save policy**, then **Run**.
3. Choose **Run paired measurement**, check the destination and confirm.
   The destination runs the selected measurement against its pinned inputs.
4. On the destination, open **Research & experiments**. Review the result,
   give a reason and choose **Keep result** if it is valid.
5. Back on the source, review the evidence and record the evaluation.
   When evaluation is required, keeping the result alone does not release
   dependent work. A successful evaluation lets the next step queue.

## Recover a run

- **Pause** to hold new dispatches. **Resume** lets eligible work proceed.
- To change the assigned agent, choose **Reassign agent**, select a
  replacement, enter the reason and confirm.
- After a failed step, inspect its attempt before **Retry node**. A retry
  consumes an attempt.
- A blocking evaluation holds the workflow even if execution succeeded.
  If you verified the result independently and have permission, select
  **Override with reason** and record what you checked.
- **Cancel run** stops new work. It does not undo changes already made.
  **Emergency stop** requests cancellation immediately. If a remote host is
  offline, reopen the existing run after reconnection to check whether the
  host confirmed the stop. Do not launch a replacement while the outcome
  is unknown.
