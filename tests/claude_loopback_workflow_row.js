export const meta = {
  name: "orchard-lifecycle",
  description: "Verify the Orchard workflow lifecycle",
  phases: [{ title: "Verify" }],
};

phase("Verify");
const child = await agent(
  "CLAUDE_FIXTURE_WORKFLOW_ROW_CHILD: Return the ORCHARD_WORKFLOW_ROW_OK marker.",
  {
    label: "orchard-lifecycle-child",
    phase: "Verify",
    schema: {
      type: "object",
      required: ["marker"],
      properties: { marker: { type: "string" } },
    },
  },
);
return { child };
