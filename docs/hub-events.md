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
