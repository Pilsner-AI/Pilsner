// Thin worker boundary; the same Rust code projects data for non-browser clients.
let worker: Worker | undefined;
let disabled = false;
let next = 0;
const pending = new Map<number, (value?: unknown[]) => void>();

export function canProject(): boolean {
  return !disabled && typeof document !== "undefined" && typeof Worker !== "undefined" &&
    typeof WebAssembly !== "undefined";
}

export async function project<T>(rows: T[]): Promise<T[] | undefined> {
  if (!canProject()) return;
  if (!worker) {
    try {
      worker = new Worker("/pilsner-worker.js");
      worker.onmessage = ({ data }) => pending.get(data.id)?.(data.rows);
      worker.onerror = () => {
        disabled = true;
        worker?.terminate();
        worker = undefined;
        for (const finish of pending.values()) finish();
      };
    } catch {
      disabled = true;
      return;
    }
  }
  const id = ++next;
  const active = worker;
  return new Promise((resolve) => {
    const timeout = setTimeout(() => pending.get(id)?.(), 3000);
    pending.set(id, (output) => {
      pending.delete(id);
      clearTimeout(timeout);
      if (!output) disabled = true;
      resolve(output as T[] | undefined);
    });
    try { active.postMessage({id,rows}); }
    catch { pending.get(id)?.(); }
  });
}
