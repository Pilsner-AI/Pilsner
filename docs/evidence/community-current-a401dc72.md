# Community export qualification

The independent Community export from commit `a401dc72653aa64225652c1468d2ddd1ef4e2cb9`
was verified outside the private source tree.

- Export: `/srv/meshify/.meshify-work/build/pilsner/release/community-a401dc72`
- Source files: 7,368 (verified before and after the run)
- Locked offline manifests: 29
- Offline journeys: 172
- Evidence log: `/srv/meshify/.meshify-work/build/pilsner/evidence/community-current-a401dc72-rerun.log`
- Evidence SHA-256: `6ad99777869c0c160452655f552cde93e2cfbbf522c899e795295958ce45415d`

The first parallel workspace run hit a transient Tailscale synthetic-test
deadline; the exact test passed in isolation, and this complete rerun passed
all 172 journeys.
