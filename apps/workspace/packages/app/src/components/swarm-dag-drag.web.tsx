// Pilsner browser and desktop drag surfaces.
import { useState, type DragEvent } from "react";
import type { SwarmDragHandleProps, SwarmDropZoneProps } from "./swarm-dag-drag";

const mime = "application/x-pilsner-swarm-node";
export const swarmPointerDrag = true;

export function SwarmDragHandle({ nodeId, title, disabled }: SwarmDragHandleProps) {
  return (
    <span
      aria-hidden="true"
      title={`Drag ${title} to move it or use it as a prerequisite`}
      data-testid={`swarm-drag-${nodeId}`}
      draggable={!disabled}
      onDragStart={(event) => {
        event.dataTransfer.effectAllowed = "copyMove";
        event.dataTransfer.setData(mime, nodeId);
      }}
      style={{ color: "#ffd27e", cursor: disabled ? "default" : "grab", padding: "6px 8px", userSelect: "none" }}
    >
      &#x2630;
    </span>
  );
}

export function SwarmDropZone({ mode, label, disabled, onDrop, children }: SwarmDropZoneProps) {
  const [over, setOver] = useState(false);
  const accepts = (event: DragEvent<HTMLDivElement>) => !disabled && event.dataTransfer.types.includes(mime);
  const order = mode === "order";

  return (
    <div
      aria-hidden={order || undefined}
      data-testid={label}
      onDragOver={(event) => {
        if (!accepts(event)) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = order ? "move" : "copy";
        setOver(true);
      }}
      onDragLeave={(event) => {
        if (!(event.relatedTarget instanceof Node) || !event.currentTarget.contains(event.relatedTarget)) setOver(false);
      }}
      onDrop={(event) => {
        setOver(false);
        if (!accepts(event)) return;
        event.preventDefault();
        const id = event.dataTransfer.getData(mime);
        if (id) onDrop(id);
      }}
      style={{
        boxSizing: "border-box", color: "#aebccc", minHeight: order ? 18 : 32,
        border: `1px dashed ${over ? "#f1b24a" : order ? "transparent" : "#4b596a"}`,
        borderRadius: 6, backgroundColor: over ? "#43321a" : "transparent",
        textAlign: "center", fontSize: 11, padding: order ? 0 : "6px 8px",
      }}
    >
      {order ? (over ? "Drop to move here" : null) : children}
    </div>
  );
}
