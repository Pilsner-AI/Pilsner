# Swarms

Open **Swarms** from the workspace menu. The graph in the editor is the
template. Each run saves its own instructions, assignments and policy revision.

1. Add nodes and choose their prerequisites. Drag cards to reorder them, or
   use the move buttons and prerequisite checkboxes. A join waits for every
   prerequisite. The editor refuses cycles.
2. Choose an existing local agent and enter instructions plus a provider
   estimate, or leave a supported step as a manual handoff. Add a measured
   experiment from **Research**. The default limits are 120 minutes, $50,
   16 active children and at most three attempts per node.
3. Save the definition. Allow the selected providers under **Policy
   guardrails** before starting the run. Review the policy revision. Changes
   apply to future runs; an active run keeps its current policy.
4. Select **Run**. Nodes become available as their dependencies finish.
   **Dispatch agent** places one frozen prompt in the assigned agent's queue.
   A manual handoff records a summary for independent review. **Run experiment**
   uses the destination evaluator; review the result in Research.
5. Review each required artifact and blocking evaluation. An authorized
   administrator can override a failed evaluation with a reason. An override
   covers one verdict and cannot supply a missing artifact or evaluation.

## Compare two reviewer reports

On the host owner's connection in a Git workspace, choose **Prepare two
reviews** in **Swarms**. Pick one file from a recent commit, one shared
question about behavior, recovery or documentation, and two Codex agents
with different models. To add one, choose **Add read-only reviewer**, pick
a model listed by the host, then choose **Create and select reviewer**.
This creates an idle agent without sending a prompt. You can also select
existing agents for this checkout with `sandbox_mode: read-only`,
`approval_policy: never` and `web_search: disabled`. The shortcut does
not change existing agents' settings.

Both reviewers must use selectable Codex models from this host. The
picker shows the model ID even if an existing agent uses an alias. Two
aliases for the same model count as one choice. The panel rechecks the
host's catalog before creating a reviewer, saving a plan, starting a run
and dispatching either step. If a model is missing or no longer selectable,
choose **Refresh changes and reviewers** and select a different pair. For
a saved plan, prepare a new review. Check run history before replacing an
interrupted run.

**Prepare two reviews** requires a host that supports pinned reviews.
Use a local owner connection and update the host if the control is missing.
Plans saved before this feature remain available for inspection. Prepare a
new plan to run them with pinned models.

The host saves both agent IDs and their exact model IDs. It checks the
assignments against its model catalog and read-only settings at launch,
before dispatch and again when a queued turn reaches the worker. If an
earlier message switches the model, the host withdraws the waiting review
instead of running it on the new model. Check the attempt in run history.
To change a reviewer or try again, prepare a new review; these plans cannot
be reassigned, retried or scheduled.

Both instructions name the full commit and relative file path and ask
reviewers to compare that commit with its parent, ignoring later commits
and uncommitted edits. The host does not create a separate checkout or
limit which files the agent can read. Check quoted references against
the selected revision before relying on either report.

Choose 1 to 60 minutes and 1 to 2,500 cents per reviewer. **Save review
plan** creates two independent local steps, each with one attempt. Both
reservations count toward the displayed total. If saving is interrupted,
choose **Check saved review**. Retry with the same plan ID only if the
host does not have it. After reconnecting, check the Swarm list first.

Review **Policy guardrails**, allow the selected provider and keep network
access and external destinations off. Choose **Run**, then **Dispatch
agent** on each step. The panel checks each reviewer's settings again
before launch. If a model or assignment changes, prepare a new plan.
Use the run history to check an interrupted dispatch before starting
again. The shortcut uses the host's existing budget and policy checks;
the reservation is not a guarantee of the final provider bill.

For a custom workflow, use the visual editor instead.
On the host owner's connection, add two **Review** steps in one workspace.
Choose a different agent and model for each. Give both the same question
and the source references to check. Set the budget and review each dispatch
as usual. A comparison does not launch either agent.

In **Execution and evidence**, select **Open comparison**. Pick two
completed local reviews, add a control such as "Does the guide cover
rollback?", and mark each answer **Supports** or **Disputes**. Paste an
exact passage from each answer. The panel shows agreement or dissent only
when both excerpts match. A separate operator note cannot supply a quote.

For a disagreement, enter a relative source reference such as
`src/restore.rs:42` if the exact path and line appear in the quoted
passage. Select **Copy follow-up** to put the disputed checks, reviewer
names, quotes, and references on your clipboard. This does not start a
new job or send the report anywhere. References identify what the reviewer
quoted; they do not independently verify the file on disk.

When two controls have the same judgments, exact quotes and source
references from both reviewers, the panel marks the later one **Same
evidence as**. The copied follow-up lists all matching control names
with one set of evidence. Changing even one cited line keeps the checks
separate. Each reviewer's attribution and quote are retained, even when
both reviewers use identical words.

The host uses the model setting recorded when each turn ran. That setting
is not an independent attestation from the provider. The comparison omits
older attempts, ambiguous answers, reports over 4 KiB, and reports that
need redaction. It needs permission to read both source timelines. Losing
access or leaving the panel clears your local classifications. Use the
separate review controls to record an evaluation or approve further work.

## Schedule a saved Swarm

On the local owner connection, save a workflow that uses only this host.
Choose **Schedule Swarm**, verify the workspace, host and policy revision,
then choose hourly or daily, a run limit (1 to 32) and an expiry (up to
30 days). Daily timers need at least two days so the first occurrence
precedes expiry. Confirm the reviewed settings and select **Create Swarm
schedule**. A running local host handles these timers. There is no extra
service to start. Missed occurrences during downtime are skipped.

Open **Schedules** to pause, resume, run once, remove the timer or inspect
the invocation log. **Run now** counts toward the same limit and leaves
the recurring time unchanged. A pause stops future automatic starts; it
does not interrupt a running Swarm. Cancel a run in **Swarms**.

An invocation queues the workflow. It does not dispatch a provider or
approve a step. The log links the invocation to its Swarm run ID. Check
that run before retrying an unconfirmed start. Another run cannot start
while the first is active. If the workflow or policy changes, remove the
old schedule and confirm a new one.

To let a registered worker accept requests for the same workflow,
[review Hub pickup](hub-scheduling.md#queue-a-saved-swarm-from-hub).
The local owner can disable it independently of the timer.

## Find pending reviews

Open **Needs you** on the local owner connection. Under **Workflow reviews**,
choose a pending approval, evidence request or experiment result. Reviews
are grouped by run, with up to 100 recent entries per host. Managed hosts
apply their Research and Swarm read permissions separately. Reconnecting
checks the current host again.

Opening a review does not start a run or cast a vote. A workflow owner
can inspect their own request but needs an independent reviewer to decide
it. Use **Review experiment** to keep or discard the measured result with
a reason. A kept measurement can still need a separate **Review evidence**
step. Closing a review refreshes the list. For a full run history, open
**Swarms** or **Research** in the workspace.

## Approvals and assignment

R3 actions and explicit approval steps always need an independent decision.
Lower risk actions follow the selected threshold. The approval card shows
the exact node, attempt, instructions, estimated spend, policy and expiry.
The original author and starter cannot approve their own action. If the
policy requires two reviewers, the votes must come from different people.

**Parent agent review** is off by default. An administrator can select a
swarm, open **Policy guardrails**, choose **Allow parent review**, then
review and save the new revision. Leave network access and external
destinations off. The setting applies to future runs. Start a fresh turn
for the parent in a trusted local workspace with bundled agent tools enabled.
For example, set automatic approval through R0 and assign a local R1
Analysis or Review step to a child the parent created in this workspace.
The parent can now list its pending requests and approve or reject that
specific step with a reason. Approval queues the reviewed attempt.

The approval card shows the actor and reason. The parent cannot select a
different provider, change the reservation, approve a reassignment, vote
for a person, approve its own work, or clear R2/R3 or explicit approval
steps. The host checks the live parent session, relationship, deadline,
attempt, scope and revisions again when applying the decision. If any
check fails, use the approval inbox to review the current state.

Outside Swarms, a parent using Pilsner's bundled tools can already list
live provider requests from descendants in the same workspace. It can
allow a request once, deny it or cancel it when the provider supports that
choice. That permission is specific to the pending action. The provider's
private prompt remains in the app; use the app when a decision needs more
context.

An authorized host owner can use **Reassign agent** on a queued turn. Select
a different agent in the same workspace with the same provider and explain
why. This keeps the instructions and estimate. Any previous approval for
that attempt is invalidated. The next dispatch and handoff picker use the
replacement, while subsequent runs still start from the saved template.

## Use a Hub Research transfer

A transfer lets a Hub operator reserve a single measurement. Run it on
the registered Unix host or direct it there from a paired Unix host.
The registered worker keeps its Hub credentials and owns the Research
result. The Swarm owner controls dispatch and the next step.

1. In **Research**, choose a local source-size experiment with a committed
   input, no sweep and no provider spend. Create an expiring schedule with
   a limit of one run. Choose a later timer so it will not use the slot
   before the transfer. In **Schedules**, refresh Hub status and copy
   the Hub target.
2. [Create a manual Research trigger](hub-scheduling.md#request-a-research-measurement-from-hub)
   on that Hub. Select the saved trigger, then **Review Swarm transfer**.
   Check the worker, host, workspace, schedule, experiment and revision.
   Choose **Create Swarm transfer** and **Copy Swarm transfer**. There is
   no need to enable pickup if the Swarm and worker share a host.
3. On the registered host open **Swarms** in that workspace. Paste into
   **Hub Research measurement**, choose **Review transfer**, then **Add
   reviewed measurement**. Connect the next step to the measurement and
   save the graph. Use **Allow Hub measurement host** and save the policy.
4. Start the run. The step is R2 or higher and follows the saved approval
   threshold. Finish any earlier measurement of the same experiment first.
   Choose **Review Hub dispatch**, check the offer, and confirm. In
   **Research**, review the result and choose **Keep** or **Discard**.
   Only a kept result meeting its target can advance the step. Any required
   Swarm artifacts and evaluations still apply.

**When the Swarm lives on a different host**, use a full commit ID for
the baseline in step 1. Pair the source with **Interact** access and
grant that device **Editor** or **Admin** in the destination workspace.
On the destination, open the one-use schedule, refresh Hub status and
choose **Review enable pickup**. Select **Allow paired Hub transfers**
before **Enable Hub pickup**. Ordinary pickup alone cannot redeem the
transfer. This option is available on supported local owner connections.

For steps 3 and 4, open **Swarms** on the source. Paste the transfer,
verify the destination workspace and frozen commit, then add the step.
Choose **Allow Hub measurement hosts** and save the policy for both
hosts. Start the run, choose **Run paired measurement** on the step,
and confirm the destination. Review the result in **Needs you** on the
destination. After **Keep**, complete any required evidence review on
the source. A disconnected source checks the original receipt when it
reconnects. It never starts a second measurement to recover a lost reply.

Offers expire within ten minutes. Before dispatch, use **Cancel unused
transfer** on Hub. After dispatch, cancel in Swarms. A transfer cannot be
retried or reassigned. After a restart check the original Research run.
If no receipt was recorded, the host does not launch a replacement.
Check Activity and the schedule history before making a new transfer.
To repeat the workflow, select **Copy to editor**, paste a fresh transfer,
review it and choose **Replace reviewed measurement**. This preserves the
step’s dependencies and review settings. Check the new target and save
the copied workflow’s host policy before starting.

## Start a measurement from a paired device

Use this when the repository lives on the machine that should do the work.
Queueing a workflow and running a measurement are two separate actions.

1. On that machine, create a source-size experiment in **Research** with a
   committed input, no sweep and no provider spend. Choose **Create swarm
   from this experiment** to save a workflow bound to this host.
2. As an administrator, open its **Policy guardrails**, choose **Allow this
   host**, and review the destination. To let paired editors queue new
   runs, choose **Allow paired run creation**. Check the revision and
   **Save policy**. This does not grant a device access or start any work.
   To use an existing Swarm instead, allow the host first, then use **Add
   to swarm** in Research. Reattach measurements saved before this step.
3. [Grant the paired device](roam.md#pair-a-device-and-choose-its-workspace-role) **Interact** access and an **Editor** role for
   this workspace. Only host-owned workflows made entirely of eligible
   measurements support paired queueing. For other workflows, start the run
   on its host and let prerequisites and required approvals complete.
4. On the device, open **Relay access**, then **View workspaces**, choose
   the workspace and **Open Swarms**. Choose the workflow. If there is no
   active run, **Queue Swarm run** previews the current template, even
   when inspecting an earlier run. Check its steps, host and policy revision.
   **Confirm queue run** adds the run without dispatching it. Choose **Run
   experiment** and verify the machine, step and attempt before confirming.
   **Leave queued** makes no change. **Retry node** only queues another
   attempt; it does not start one.
5. Open **Needs you: Research reviews** to check a measured result and give
   a reason to keep or discard it. After an interrupted connection, refresh
   before trying again. Removing the original device's access prevents
   keeping that pending result, even after a restart or a new grant.
   A current reviewer can still discard it.

Removing a named host from policy blocks future runs containing its assigned
steps. It does not move those steps to the machine holding the controls.

## Run a workflow step on another machine

From the source workspace, add a paired measurement in **Swarms**. Choose
the destination machine, workspace and experiment. Review its committed
baseline and the device grant. Both hosts must be allowed by the workflow
policy. A cross-host measurement is at least R2 and follows the approval
threshold. It runs the built-in source-byte evaluator on the destination.

After dispatch, open **Research** on the destination to keep or discard
the result. A measurement does not unblock its dependents until the
destination accepts it and any required source evaluation passes. If the
connection drops, reconnect to recover the original receipt. For an
unconfirmed stop, check the run on its destination before starting again.

## Select several machines or choose from a host pool

Use **Selected hosts** to add one step on each machine, or **Host pool**
to compare alternatives and choose one destination. Both use offers from
paired machines. An offer has a fixed workspace and saved measurement or
agent workflow. You do not need to enter host IDs.

1. Under **Topology for new nodes**, choose **selected hosts** or **host pool**.
   Choose **Choose measurements** or **Choose agent workflows**. Select
   one offer per host, up to 16 hosts. Picking another offer on the same
   host replaces that selection.
2. Review the destinations and total estimate. A pool needs at least two
   alternatives. Agent offers must share a step type and risk level. The
   editor considers offers that fit the remaining budget, then favors fewer
   assigned steps in this draft, lower estimated cost, and finally host ID.
   This is a draft recommendation, not a live CPU or queue measurement.
3. Expand **Show identifiers** to verify the exact destination. Add the
   pinned steps or the recommended step. The editor checks each chosen
   registration and offer again. If any has changed, nothing is added.
4. Add prerequisites as usual. To join two branches, select both pinned
   steps as prerequisites of the next node. Save the graph, review the
   host and provider policy, and explicitly start and dispatch the run.

The saved graph uses the same paired nodes as a single-machine selection.
No work starts on save. A pool never silently switches the destination
after confirmation. To use another machine, review a new selection.
The destination's own access and review rules still apply.

## Ask another machine to run its own agent

The destination owner chooses the agent and writes its instructions. The
source owner can request that saved step, but cannot supply a different
prompt or dispatch the destination's agent.

For a managed installation, use a pre-paired Interact device. The source
owner needs **Discover Swarm placement destinations** and **Send Swarm
placement requests**. Grant **Offer a Swarm placement template** to the
destination owner and **Receive Swarm placement requests** to the exact
paired device on that host. These grants do not open the general host
directory. Workspace access, Swarm read/start, owner dispatch, and the
one-use approval to save each host's guardrails are separate. If a grant
is withdrawn, refresh before requesting or confirming work.

1. On the destination, open **Swarms** with a fresh graph. Choose **Use
   local agent offer template**, assign a local agent, and enter the
   instructions and provider estimate. Use a single R2 or R3 step with one
   attempt. Choose **Create visual DAG**. Under **Policy guardrails**,
   select **Allow paired agent requests**, review the host and provider,
   then **Save policy**. Give the requesting machine an Interact pairing
   and an Editor or Admin device grant for this workspace.
2. On the source, choose **Add paired agent node**, select the machine and
   its offered workflow, and set any prerequisites. Save the graph. Allow
   both hosts and the provider in policy. Start the run, review the request,
   and choose **Send agent request**. This queues a review on the destination.
3. On the destination, open the incoming run. Verify the paired device ID
   against workspace access. The reported host label comes from the source.
   Review the local instructions, provider, risk and reservation before
   **Confirm local dispatch**. Any required approvals remain independent.
4. Complete the destination review, then check the source run. The paired
   step returns status and bounded spend, not a transcript or provider
   response. Required source evidence and evaluations still block dependents.

Reconnecting checks the original receipt without launching again. A request
rejected locally before sending has zero spend. If delivery or provider spend
cannot be confirmed, the budget counts the reservation. Check the destination
before starting another run. After the active run ends, **Stop offering agent
workflow** and save the policy to remove this offer.

## Draft a workflow from a paired device

On the host, open **Policy guardrails** for a host-owned Swarm with one
source-bytes experiment. Choose **Allow this host**, then **Allow paired
draft creation** and **Save policy**. This is separate from allowing paired
editors to queue runs.

On a paired device with Interact access and a workspace Editor role, open
**Swarms** in the paired workspace and choose the source workflow. Choose
**Create measurement draft**, review the host, committed input and limits,
and name the draft. **Confirm save draft** saves one copy with one attempt
and no provider spending. The save does not create a run. Refresh Swarms if
the device cannot confirm the save. If the app closed before confirmation,
review the same source and use the same name to recover the receipt. On
the same pairing and policy revision, an unchanged proposal returns the
original draft. Choose a different name to create another copy.

The saved draft appears in the same workspace. On the host, the owner can
inspect it and allow its destination under **Policy guardrails** before
running it locally. It does not inherit either paired creation permission.
The source owner can turn off draft creation without removing existing drafts.

## Recovery and limits

Pause stops new claims. Cancel asks for confirmation. Emergency stop requests
cancellation immediately. The host withdraws pending messages by exact
receipt. It interrupts a running turn only where the provider and runtime
can verify the specific turn; it does not kill a shared provider process.
Review uncertain provider work before retrying. A restart never treats a
missing receipt as a successful action or automatically resends a prompt.

The current dispatcher supports local agent turns, reviewed paired agent
requests, local, paired and Hub measurements, approval steps and manual
submissions. Additional graph templates and
placement options describe intended work; they do not grant arbitrary shell,
Git, browser or remote execution. A provider estimate is not a billing cap
enforced by the provider. Paired measurements do not enable arbitrary remote
agent or command execution.
