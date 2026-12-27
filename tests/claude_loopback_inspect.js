export const meta = {
  name: "orchard-inspection",
  description: "Inspect the Orchard fixture project",
  phases: [{ title: "Inspect" }],
};

phase("Inspect");
const { repoPath } = typeof args === "string" ? JSON.parse(args) : args;
const report = await agent(
  `CLAUDE_FIXTURE_INSPECT_CHILD: Read README.md, docs/product.md, docs/architecture.md, and package.json at ${repoPath}. Return a project report without editing the files.`,
  { label: "orchard-inspector", phase: "Inspect" },
);
return { report };
