# Help and release notes

Production Chromium export `web-205` passed all six sidebar Help scenarios,
including both phone layouts, without retries. Diagnostics, shortcut filtering,
the Settings links, and both contact topics passed. Browser requests to the
site were intercepted after opening the actual link. The test checks the
exact destination, not live form submission. Opening the release notes made
no external requests. The preview date, highlights and expandable sections
rendered without a network connection.

The app typecheck, 50 parser/desktop-update tests and the browser Markdown
test passed (`help-unit-205.log`, `help-205.log`). The Apple Silicon callout
now sends users to the Pilsner download page; this is not a native macOS
installer result. No upstream release feed, ticket form, Discord invite or
sponsor page is used by these actions.
