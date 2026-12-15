"""Subprocess limits for journeys that exercise the background CLI."""


def cli_timeout(args, ordinary):
    # Let the CLI report its own 30-second readiness failure. A restart
    # also has to stop the previous host and release its endpoint.
    if args[:2] == ("daemon", "start"):
        return max(ordinary, 45)
    if args[:2] == ("daemon", "restart"):
        return max(ordinary, 60)
    return ordinary
