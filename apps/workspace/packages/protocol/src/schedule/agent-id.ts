const PILSNER_AGENT_ID =
  /^agt_([0-9a-f]{8})([0-9a-f]{4})([0-9a-f]{4})([0-9a-f]{4})([0-9a-f]{12})$/i;
const SCHEDULE_AGENT_GUID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;

/** Wire schedule targets use GUIDs; the Pilsner agent view uses agt_ IDs. */
export function scheduleAgentGuid(id: string): string {
  if (id.length !== 36) return id;
  const parts = id.startsWith("agt_") && PILSNER_AGENT_ID.exec(id);
  if (parts) return parts.slice(1).join("-").toLowerCase();
  return SCHEDULE_AGENT_GUID.test(id) ? id.toLowerCase() : id;
}
