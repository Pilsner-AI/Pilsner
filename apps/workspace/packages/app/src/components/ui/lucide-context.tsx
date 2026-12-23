import { createContext, useContext, type PropsWithChildren } from "react";

type LucideContextValue = { strokeWidth?: number };

const LucideContext = createContext<LucideContextValue>({});

/** Compatibility context for Lucide versions that do not export its context subpath. */
export function LucideProvider({
  strokeWidth,
  children,
}: PropsWithChildren<{ strokeWidth?: number }>) {
  return <LucideContext.Provider value={{ strokeWidth }}>{children}</LucideContext.Provider>;
}

export function useLucideContext(): LucideContextValue {
  return useContext(LucideContext);
}
