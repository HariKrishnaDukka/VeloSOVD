// The ECU the user is looking at, shared by the Explorer, Faults and Operations windows,
// so "open faults for ECM" really shows ECM. Display state only; no session data.
import { useSyncExternalStore } from "react";

let current = "";
const listeners = new Set<() => void>();

export const selectedEcu = () => current;

export function selectEcu(id: string) {
  if (id === current) return;
  current = id;
  listeners.forEach((l) => l());
}

export const useSelectedEcu = () =>
  useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    selectedEcu,
  );
