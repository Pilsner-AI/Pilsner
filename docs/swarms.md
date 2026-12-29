# Swarms

Pilsner uses one canonical DAG model for GUI-first swarm control. A swarm
definition contains typed nodes, dependencies, risk classes, artifact
requirements, budgets, and evaluator requirements. Workflow editors and future
peer-oriented behaviors compile into this model rather than creating separate
schedulers.

The current implementation provides:

- Rust domain validation for acyclic graphs, bounded retries, fan-out, depth,
  risk thresholds, and default budgets (120 minutes, $50, 16 parallel).
- SQLite persistence for definitions, nodes, runs, artifacts, and audit-ready
  run state.
- Versioned protocol and client methods for listing, creating, and controlling
  swarms.
- A workspace GUI panel with a visual node-column graph, budget summary, DAG
  creation, and run/pause/stop controls.

The next scheduler increment will connect node dispatch to existing child
delegation, provider queues, Hub placement, and Roam action receipts. Completion
will require required artifacts and blocking evaluator approval, with recorded
operator override.
