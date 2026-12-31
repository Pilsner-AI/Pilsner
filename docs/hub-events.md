# Review activity and unmatched events in Hub

Each Activity table has independent Previous and Next controls. Use
provider and time range to narrow both lists. Use status, trigger and
worker on runs, or the unmatched reason on receipts. Search matches literal
text in operational fields such as the source, workspace and trigger.
It does not search the original event body, prompts or worker output.
The reply column reports delivery state and attempts separately from
the run outcome. A successful run need not have a successful reply.
In **Activity > Runs**, set **Review filter** to **Needs attention** to find
failed, interrupted, timed-out or rejected work and failed or unconfirmed
completion replies. Select **Review** for the current states. Only an
operator whose key also has `dispatch` access can reconcile an unconfirmed
reply. This filter stays in the console and does not send notifications.

Open an organization using a key with the `activity` scope. Under
**Activity > Unmatched events**, select **Review** for a receipt. Hub shows
when the event arrived, its source, the configured connection when available,
and why no run started. It does not return the original event body, external
sender, resource or channel identifiers, or delivery credentials.

**No trigger for this source** means no enabled trigger declares that event
source. **Did not pass trigger filters** means an enabled trigger declared
the source but did not match the event's connection or filters. Review the
trigger YAML before trying the event again.

With both `activity` and `dispatch` scopes, select **Dispatch again** on an
eligible unmatched provider receipt. Hub evaluates the saved event against the
current enabled triggers and their filters. This can queue runs for more than
one matching trigger, using the revisions active when dispatched. Hub never
modifies the original receipt or rebuilds provider reply authority for an
operator retry. Manual, scheduled, direct webhook, and private message
events cannot be dispatched again from this view.

For a [Telegram, WhatsApp or Signal command](../crates/hub/README.md#private-command-inboxes),
filter Activity by service. A command that did not match leaves a receipt
without its sender ID or message body. Fix the rule and send a **new**
command. A delivery retry cannot revive a rejected command. Look for a
run before sending another command if the delivery status is uncertain.
The approved sender list remains in the trigger configuration. A matched
agent run retains its rendered prompt, including any command text the
author chose to include.

The Signal bridge retries transient transport and server errors up to
three attempts within 70 seconds. It honors numeric retry delays up to
60 seconds when the message will still be fresh. The bridge is a live
stream, not a durable queue. If delivery fails it reports a generic error
and returns a failure status at end of input. Hub receipts survive restarts.

If no current trigger can queue the event, the attempt returns a conflict and
leaves no additional receipt or run. Once it queues work, Hub stores the new
receipt and links it to the original in the same database transaction. Further
requests return that same receipt and its run IDs. Retrying a provider's
original delivery separately still returns the original receipt. This
applies across Hub restarts and database connections.

The API uses the same organization bearer key as the browser console:

| Endpoint | Required scopes | Success |
| --- | --- | --- |
| `GET /v1/organizations/{org}/activity/unmatched/{receipt}` | `activity` | `200` with bounded diagnostic details |
| `POST /v1/organizations/{org}/activity/unmatched/{receipt}/replay` | `activity`, `dispatch` | `202` for new runs or `200` for the stored result |

Dispatching again is a Pilsner operator action beyond the pinned Hub v0.12.0
review workflow. See the [Hub API](../crates/hub/README.md) for cursor and
filter parameters. The browser requests summary pages without worker output.

### Slack and Discord tools

Use **Integration access** in the trigger form or declare the scope in YAML.
Grants are optional. Direct-message and Research triggers cannot use them.
The connection must be configured for this organization in Hub's reply
configuration. Tokens remain on Hub.

```yaml
run:
  tools:
    slack:
      connection: engineering
      actions: [post]
      channels: [C012AB3CD]
    discord:
      connection: community
      actions: [read, post]
      channels: ["123456789012345678"]
```

Each grant needs one or both actions and 1 to 50 channel IDs. Use a new
agent or continuation key when changing grants for a continuing session.
Edit drafts with YAML anchors or aliases in YAML view.

Read tools list granted IDs and read messages with bounded pagination.
Discord can also read exact message URLs, list forum threads, and scan
recent messages. A Discord thread must belong to a granted parent.
Slack posts can optionally supply a thread starter timestamp; Discord
posts can target an existing thread or open a thread from a channel message.

A post returns a durable receipt. Repeat the same JSON-RPC request ID and
arguments during the live execution to check its state. Hub retries definite
rejections that can safely be retried and records an ambiguous send as
uncertain. An integration post does not count as a required reply to a
signed arrival.

### Native approval settings and busy follow-ups

Set approval restrictions under `run.agent.options`. The connector only
advertises exact settings listed in its local `--native-approval-grants`
JSON file, keyed by provider ID. For example:

```json
{
  "codex": [
    {
      "approval_policy": "never",
      "sandbox_mode": "read-only",
      "web_search": "disabled"
    }
  ]
}
```

The trigger must request one of those objects exactly. Codex accepts
read-only sandbox and approval settings; Claude accepts tool denies and a
sandbox that fails if unavailable; OpenCode accepts tool denies and explicit
read-only allowances, with other tools denied. Changing these settings requires
a new agent or continuation key.

When `--allow-busy-steering PROVIDER` names a granted Pi or OMP profile,
Hub can deliver a follow-up within the active provider turn. The follow-up
keeps the parent deadline and its own lease. A provider rejection does not
queue a new turn. These adapters do not provide Hub execution MCP in this
mode, so triggers that require MCP tools cannot use this path.

Claude Code uses a private startup exchange for trigger tools. Configure a
Claude version supporting dynamic MCP servers over stream JSON; a missing
or failed server stops the launch before the prompt. A local connector
can use only the job's named tools. Every call is subject to the current
host policy and to the grants on the selected Hub execution. An explicit
manual approval rule is never converted into a persistent grant.
