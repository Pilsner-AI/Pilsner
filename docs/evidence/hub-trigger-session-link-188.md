# Open a trigger agent from Hub run review

A worker reports the identity returned by the authenticated local daemon
along with the agent ID on an active run lease. Hub records that server
identity once. Authorized run detail contains an **Open agent in Pilsner**
link while the agent is running or its completed session remains available.
The link is absent after worker revocation or loss of the workspace grant.
The external conversation link still goes through Hub and contains no
daemon identity or bearer credential.

SQLite and isolated PostgreSQL fixtures deny a different organization's key,
reject replacement of the bound daemon, and hide the target on worker
revocation. The Chromium fixture follows a conversation link, authorizes
run review, and checks the exact `pilsner://h/<server>/agent/<agent>` link.
The actual scoped connector and daemon fixture confirms that the URL
contains the authenticated daemon ID for the continued agent. No external
account was contacted. The Hub browser fixture checks the navigation
target; it does not drive the OS protocol association itself.

Logs: `hub-188-session-link-browser.log`, `hub-188-session-link-connector.log`,
`hub-188-session-link-sqlite.log`, and `hub-188-session-link-postgres.log`.
