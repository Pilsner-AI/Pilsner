# Host-managed provider updates

An update command is optional and belongs in the daemon's `config.json`.
Set `providers.<provider>.updateCommand` to an object with an absolute
`program` path and an optional `args` array. For example:

```json
{
  "providers": {
    "codex": {
      "updateCommand": {
        "program": "/absolute/path/to/operator-managed-updater",
        "args": []
      }
    }
  }
}
```

An authenticated local owner can start the configured command through the
provider's update action. The daemon launches it directly from the Pilsner
home with a cleared environment and no standard input. Keep credentials out
of arguments and output: clients with daemon read access can observe the
updater's stdout and stderr. The updater should finish in two minutes and
manage any child processes it starts.

An update continues if its initiating client disconnects. Reconnecting
observers see the latest operation and retained output. Refreshing installation
details or checking for updates with refresh clears a failed operation. A
successful operation stays visible until it is replaced or the daemon restarts.
Pilsner does not supply a vendor command or query vendor release services.
