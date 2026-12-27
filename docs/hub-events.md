# Review activity and unmatched events in Hub

Each Activity table has independent Previous and Next controls. Use
provider and time range to narrow both lists. Use status, trigger and
worker on runs, or the unmatched reason on receipts. Search matches literal
text in operational fields such as the source, workspace and trigger.
It does not search the original event body, prompts or worker output.
The reply column reports delivery state and attempts separately from
the run outcome. A successful run need not have a successful reply.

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
operator retry. Manual, scheduled, and direct webhook events cannot be
dispatched again from this view.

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
Grants are optional and can be used with any ordinary trigger source.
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
