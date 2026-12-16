pub(super) const RESOLUTION: &str = "\
Hub origin precedence: positional origin (login and connect) or --hub, then \
PILSNER_HUB_URL, then the active saved login. There is no default Hub origin.\n\
Credential precedence: --api-key, then PILSNER_HUB_API_KEY, then a saved login \
for the exact resolved origin. A supplied key requires an explicit origin. \
Overriding a different PILSNER_HUB_URL requires a separate --api-key.\n\
Login uses browser approval. Worker management uses the saved registration.";
