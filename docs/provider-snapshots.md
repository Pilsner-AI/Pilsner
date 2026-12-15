# Provider snapshot delivery

Use `pilsner_catalog::compact::payload` with the snapshot already filtered for
the connection, `Capabilities::from_client`, and `Scope::Global` or
`Scope::Workspace`. Pass `Delivery::Get(&request)` for a get response, or
`Delivery::Update { subscription_id }` for an update. Wrap the result in the
existing response or update message. A global snapshot omits `cwd`.

Legacy clients receive full `entries`. Compact clients receive models with
shared `thinkingSets` and a content hash. A get whose `ifNoneMatch` or
`knownHashes` matches sends `notModified` and no body, even when the client
originally received that body for another workspace.

With snapshot references, freshness is carried separately in `fetchedAt`, so
a freshness change does not invalidate the body. Updates send a reference;
a get by a client that does not know that hash sends the compact body. A
compact client without references receives freshness in the body and gets
the body on each update. The catalog does not track per-connection delivery
or change visibility policy; the daemon owns those decisions.
