# Interactive provider permissions

Use `launch_with_permissions(request, PermissionListener::new(sender, timeout))`
to receive normalized permission requests. Keep the receiver live and
give the channel capacity of at least two. Each request reserves room
for its resolution before it is published. The timeout applies separately
to each request, is capped at ten minutes, and a zero timeout disables
interaction. The existing `launch(request)` API remains noninteractive.

`PermissionEvent::Requested { request }` includes a run-local random
`PermissionId`, provider, kind, title, optional bounded detail, and typed
choices. An authorized listener replies with
`run.control.resolve_permission(request.id, choice).await`. Choices are
`AllowOnce`, `Deny`, and `Cancel`. A stale ID or a choice the request did
not offer returns an error. Treat provider display text as untrusted and
escape it before rendering. A displayed command can contain sensitive text;
the adapter does not persist permission requests in the normal native
event stream.

`PermissionEvent::Resolved { resolution }` includes the ID, disposition
and reason. It means the native response was written to the provider pipe,
or the request died with the provider (`ProviderEnded`). It is not proof
the provider performed the proposed tool action. Timeout, an unavailable
listener or a full channel use a denial; stopping the run cancels its
pending requests before interrupting it. No request or authorization
survives process restart. The host authenticates and authorizes whoever
decides a permission.

Codex handles app-server command and file change approval callbacks with
`accept`, `decline` and `cancel`. A configured listener enables the native
`on-request` policy. With no listener, the adapter retains its
noninteractive policy and never approves a callback. ACP maps allow and deny
to unambiguous `allow_once` and `reject_once` options when available. It does
not select persistent or ambiguous options. Unsupported callback methods,
including user-input and broad permission grants, are rejected.

This layer handles explicit callbacks; it does not sandbox the provider
process or replace its own file, network and tool policies.
