// Native authoring uses the editor's tap and accessibility controls.
import type { ReactNode } from "react";

export type SwarmDragHandleProps = { nodeId: string; title: string; disabled: boolean };
export type SwarmDropZoneProps = {
  mode: "order" | "prerequisite";
  label: string;
  disabled: boolean;
  onDrop: (nodeId: string) => void;
  children?: ReactNode;
};

export const swarmPointerDrag = false;
export function SwarmDragHandle(_props: SwarmDragHandleProps) { return null; }
export function SwarmDropZone(_props: SwarmDropZoneProps) { return null; }
