import { createContext, useContext, type PropsWithChildren } from "react";

type LucideContextValue = { strokeWidth?: number };

const LucideContext = createContext<LucideContextValue>({});

/** Small compatibility context for Lucide 1.50, which does not export its old context subpath. */
export function LucideProvider({
  strokeWidth,
  children,
}: PropsWithChildren<{ strokeWidth?: number }>) {
  return <LucideContext.Provider value={{ strokeWidth }}>{children}</LucideContext.Provider>;
}

export function useLucideContext(): LucideContextValue {
  return useContext(LucideContext);
}
