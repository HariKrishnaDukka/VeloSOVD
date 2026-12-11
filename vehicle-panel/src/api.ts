import { invoke } from "@tauri-apps/api/core";

export type Fault = { code: string; status: number };
export type Signal = {
  name: string;
  did: number;
  value: number;
  unit: string;
  raw: string;
  min: number;
  max: number;
};
export type Ecu = { id: string; faults: Fault[]; signals: Signal[] };
export type Zone = { zone: string; socket: string; ecus: Ecu[] };

export const ZONES = ["FRONT", "REAR"] as const;

export const snapshot = (zone: string) => invoke<Zone>("panel_snapshot", { zone });

export const setSignal = (zone: string, ecu: string, signal: string, value: number) =>
  invoke<string>("panel_signal_set", { zone, ecu, signal, value });

export const setFault = (zone: string, ecu: string, code: string, status: number | null) =>
  invoke<string>("panel_fault_set", { zone, ecu, code, status });

export const clearFault = (zone: string, ecu: string, code: string | null) =>
  invoke<string>("panel_fault_clear", { zone, ecu, code });

export const hex = (n: number, width = 2) =>
  "0x" + n.toString(16).toUpperCase().padStart(width, "0");
