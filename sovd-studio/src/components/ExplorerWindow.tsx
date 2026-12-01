// M3: Explorer window. A tree of zone -> ECU -> what the ECU offers (data, faults,
// operations), built from the topology and the resources central lists for the ECU.
// Read only: every request is a GET through the Rust core. Faults and Operations open in
// their own windows. The raw UDS node (Engineer, arrives with M4) is a placeholder.
//
// In C terms: the display layer; no rule lives here.
import { useCallback, useEffect, useState } from "react";
import type { IDockviewPanelProps } from "dockview-react";
import { RefreshCw } from "lucide-react";
import { z } from "zod";
import { api } from "../services/api";
import { studio } from "../services/studio";
import { describe, inTauri, notifySessionLost, request } from "../services/transport";
import { ValueSchema, type DiagnosticValue, type ResourceDescriptor, type VehicleTopology } from "../types";
import { selectEcu, selectedEcu, useSelectedEcu } from "../shell/selection";

type TreeNode =
  | { kind: "ecu" }
  | { kind: "data"; resource: ResourceDescriptor }
  | { kind: "faults" }
  | { kind: "operations" }
  | { kind: "raw" };

type Reading = { status: number; ms: number; value: DiagnosticValue | null };

const countOf = (body: string) => z.array(z.unknown()).parse(JSON.parse(body)).length;
const plural = (n: number | null, word: string) => (n === null ? `… ${word}s` : `${n} ${word}${n === 1 ? "" : "s"}`);

export default function ExplorerWindow({ api: panelApi, containerApi }: IDockviewPanelProps) {
  const ecuId = useSelectedEcu();
  const [topology, setTopology] = useState<VehicleTopology | null>(null);
  const [resources, setResources] = useState<ResourceDescriptor[]>([]);
  const [faultCount, setFaultCount] = useState<number | null>(null);
  const [opCount, setOpCount] = useState<number | null>(null);
  const [node, setNode] = useState<TreeNode>({ kind: "ecu" });
  const [reading, setReading] = useState<Reading | null>(null);
  const [role, setRole] = useState("");
  const [pollMs, setPollMs] = useState(5000);
  const [visible, setVisible] = useState(panelApi.isVisible);
  const [updated, setUpdated] = useState("");
  const [error, setError] = useState("");

  const fail = useCallback((e: unknown) => {
    if (!notifySessionLost(e)) setError(describe(e));
  }, []);

  // Poll only while this window is the visible tab.
  useEffect(() => {
    const sub = panelApi.onDidVisibilityChange((e) => setVisible(e.isVisible));
    return () => sub.dispose();
  }, [panelApi]);

  useEffect(() => {
    if (!inTauri()) return;
    studio.pollIntervalMs().then(setPollMs).catch(() => undefined);
    studio.session().then((s) => setRole(s?.role ?? "")).catch(() => undefined);
    api
      .topology()
      .then((t) => {
        setTopology(t);
        if (!selectedEcu()) selectEcu((t.ecus.find((e) => e.id === "ECM") ?? t.ecus[0])?.id ?? "");
      })
      .catch(fail);
  }, [fail]);

  // A different ECU (chosen here or in another window) starts from its own node.
  useEffect(() => {
    setNode({ kind: "ecu" });
    setResources([]);
    setFaultCount(null);
    setOpCount(null);
    setReading(null);
  }, [ecuId]);

  const loadEcu = useCallback(async () => {
    if (!ecuId) return;
    try {
      const [list, faults, ops] = await Promise.all([api.resources(ecuId), studio.faultList(ecuId), studio.operationList(ecuId)]);
      if (faults.status < 200 || faults.status >= 300) throw new Error(`central answered HTTP ${faults.status}`);
      setResources(list);
      setFaultCount(countOf(faults.body));
      setOpCount(ops.length);
      setUpdated(new Date().toLocaleTimeString());
      setError("");
    } catch (e) {
      fail(e);
    }
  }, [ecuId, fail]);

  useEffect(() => {
    if (inTauri() && visible) void loadEcu();
  }, [loadEcu, visible]);

  const readValue = useCallback(async (path: string) => {
    const res = await request("GET", path);
    const ok = res.status >= 200 && res.status < 300;
    setReading({ status: res.status, ms: res.elapsed_ms, value: ok ? ValueSchema.parse(JSON.parse(res.body)) : null });
    setUpdated(new Date().toLocaleTimeString());
  }, []);

  // Refresh what the open node shows, at the single polling interval, only while visible.
  useEffect(() => {
    if (!inTauri() || !visible || !ecuId) return;
    const tick = async () => {
      try {
        if (node.kind === "data") await readValue(node.resource.path);
        else if (node.kind === "faults" || node.kind === "operations") await loadEcu();
      } catch (e) {
        fail(e);
      }
    };
    const timer = window.setInterval(() => void tick(), pollMs);
    return () => window.clearInterval(timer);
  }, [visible, ecuId, node, pollMs, readValue, loadEcu, fail]);

  const choose = (n: TreeNode) => {
    setNode(n);
    setError("");
    if (n.kind === "data") void readValue(n.resource.path).catch(fail);
  };
  const openWindow = (id: "faults" | "operations") => containerApi.getPanel(id)?.api.setActive();

  if (!inTauri()) {
    return <div className="h-full bg-[#080d18] p-4 text-sm text-slate-400">The Explorer window is available in the desktop app.</div>;
  }

  const ecu = topology?.ecus.find((e) => e.id === ecuId) ?? null;
  const zone = topology?.zones.find((z) => z.id === ecu?.zone) ?? null;
  const dataItems = resources.filter((r) => r.kind === "data");
  const hasFaults = resources.some((r) => r.kind === "faults");
  const hasRaw = role === "engineer" && resources.some((r) => r.kind === "diagnostic-request");
  const row = (active: boolean, extra = "") =>
    `flex w-full items-center justify-between gap-2 rounded-md border px-2 py-1.5 text-left ${active ? "border-cyan-400 bg-[#12233a]" : "border-transparent"} ${extra}`;

  return (
    <div className="h-full overflow-auto bg-[#080d18] text-[13px] text-slate-100">
      <div className="flex min-h-full gap-4 p-5">
        <aside className="flex w-[340px] shrink-0 flex-col gap-1 self-start rounded-xl border border-slate-800 bg-[#0b1220] p-4">
          <div className="eyebrow">VEHICLE</div>
          <div className="mb-2 text-[15px] font-semibold">
            {topology ? `${topology.vehicle.id} · ${plural(topology.ecus.length, "ECU")}` : "…"}
          </div>
          {topology?.zones.map((z) => (
            <div key={z.id} className="flex flex-col gap-0.5">
              <div className="px-1 pb-1 pt-2.5 text-xs tracking-[0.06em] text-slate-400">▾ {z.name.toUpperCase()}</div>
              {topology.ecus
                .filter((e) => e.zone === z.id)
                .map((e) => (
                  <div key={e.id} className="flex flex-col gap-0.5">
                    <button onClick={() => selectEcu(e.id)} className={row(e.id === ecuId && node.kind === "ecu", "pl-5 font-semibold")}>
                      <span>
                        {e.id === ecuId ? "▾" : "▸"} {e.id}
                      </span>
                    </button>
                    {e.id === ecuId && (
                      <>
                        {dataItems.map((r) => (
                          <button key={r.id} onClick={() => choose({ kind: "data", resource: r })} className={row(node.kind === "data" && node.resource.id === r.id, "pl-10")}>
                            Data · {r.id}
                          </button>
                        ))}
                        {hasFaults && (
                          <button onClick={() => choose({ kind: "faults" })} className={row(node.kind === "faults", "pl-10")}>
                            Faults · {faultCount ?? "…"}
                          </button>
                        )}
                        {opCount !== null && (
                          <button onClick={() => choose({ kind: "operations" })} className={row(node.kind === "operations", "pl-10")}>
                            Operations · {opCount}
                          </button>
                        )}
                        {hasRaw && (
                          <button onClick={() => choose({ kind: "raw" })} className={row(node.kind === "raw", "pl-10 !border-dashed !border-slate-600")}>
                            <span>Raw UDS request</span>
                            <span className="whitespace-nowrap text-[11px] text-slate-400">Engineer · M4</span>
                          </button>
                        )}
                      </>
                    )}
                  </div>
                ))}
            </div>
          ))}
        </aside>

        <section className="flex min-w-0 flex-1 flex-col gap-4">
          {error && <div className="rounded-lg border border-rose-500/40 bg-rose-950/40 px-3 py-2 text-rose-200">{error}</div>}
          <div className="flex flex-col gap-3.5 rounded-xl border border-slate-800 bg-[#0b1220] p-5">
            {node.kind === "ecu" && (
              <>
                <div>
                  <div className="eyebrow">ECU</div>
                  <h1 className="mb-0.5 mt-1 font-mono text-2xl font-bold">{ecuId || "—"}</h1>
                  <div className="text-slate-300">{ecu?.name ?? "—"}</div>
                </div>
                <dl className="grid grid-cols-[140px_1fr] gap-y-1.5 text-xs">
                  <dt className="text-slate-400">Domain</dt>
                  <dd>{ecu?.domain ?? "—"}</dd>
                  <dt className="text-slate-400">Zone</dt>
                  <dd>{zone?.name ?? "—"}</dd>
                  <dt className="text-slate-400">CAN interface</dt>
                  <dd className="font-mono">{ecu?.can_interface ?? "—"}</dd>
                  <dt className="text-slate-400">DoIP logical address</dt>
                  <dd className="font-mono">{ecu ? `0x${ecu.doip_logical_address.toString(16).toUpperCase()}` : "—"}</dd>
                </dl>
              </>
            )}
            {node.kind === "data" && (
              <>
                <div>
                  <div className="eyebrow">{ecuId} › DATA</div>
                  <h1 className="mb-0 mt-1 font-mono text-2xl font-bold">{node.resource.id}</h1>
                  <div className="text-slate-300">{node.resource.description}</div>
                </div>
                <div className="flex flex-wrap items-center gap-2.5">
                  <span className="rounded-md border border-slate-700 bg-slate-900 px-2 py-0.5 font-mono text-xs font-semibold">GET</span>
                  <span className="font-mono">{node.resource.path}</span>
                  {reading && (
                    <span className={`text-xs font-semibold ${reading.status < 300 ? "text-emerald-300" : "text-rose-300"}`}>
                      {reading.status} · {reading.ms} ms
                    </span>
                  )}
                </div>
                <div className="rounded-xl border border-slate-800 bg-[#080d18] px-5 py-4">
                  <div className="text-xs text-slate-400">{reading?.value?.name ?? "Value"}</div>
                  <div className="mt-0.5 text-[44px] font-bold">
                    {reading?.value ? reading.value.value.toFixed(1) : "…"}{" "}
                    <span className="text-lg font-medium text-slate-300">{reading?.value?.unit ?? ""}</span>
                  </div>
                  <div className="mt-1 text-xs text-slate-400">
                    Updated {updated || "—"} · refreshes every {pollMs / 1000} s while this window is visible
                  </div>
                </div>
              </>
            )}
            {node.kind === "faults" && (
              <>
                <div>
                  <div className="eyebrow">{ecuId} › FAULTS</div>
                  <h1 className="mb-0 mt-1 text-2xl font-bold">{plural(faultCount, "fault")}</h1>
                  <div className="text-slate-300">{resources.find((r) => r.kind === "faults")?.description}</div>
                </div>
                <div className="text-xs text-slate-400">The list, the decoded status bits and clearing are in the Faults window.</div>
              </>
            )}
            {node.kind === "operations" && (
              <>
                <div>
                  <div className="eyebrow">{ecuId} › OPERATIONS</div>
                  <h1 className="mb-0 mt-1 text-2xl font-bold">{plural(opCount, "operation")}</h1>
                </div>
                <div className="text-xs text-slate-400">Capabilities, starting and the execution history are in the Operations window.</div>
              </>
            )}
            {node.kind === "raw" && (
              <>
                <div>
                  <div className="eyebrow">{ecuId} › RAW UDS</div>
                  <h1 className="mb-0 mt-1 text-2xl font-bold">Raw UDS request</h1>
                </div>
                <div className="text-slate-300">Arrives with the next milestone (trace and raw UDS). Engineer only; central enforces it.</div>
              </>
            )}
            {node.kind !== "raw" && (
              <div className="flex flex-wrap gap-2.5">
                <button
                  onClick={() => {
                    void loadEcu();
                    if (node.kind === "data") void readValue(node.resource.path).catch(fail);
                  }}
                  className="flex h-9 items-center gap-1.5 rounded-lg border border-slate-700 bg-slate-900 px-4"
                >
                  <RefreshCw size={14} /> Refresh
                </button>
                <button onClick={() => openWindow("faults")} className="h-9 rounded-lg border border-slate-700 px-4">
                  Open faults for {ecuId}
                </button>
                <button onClick={() => openWindow("operations")} className="h-9 rounded-lg border border-slate-700 px-4">
                  Open operations for {ecuId}
                </button>
              </div>
            )}
          </div>
          <div className="rounded-xl border border-slate-800 bg-[#0b1220] px-5 py-4 text-xs text-slate-300">
            Reading is open to every role. Nodes your role may not use are hidden, not greyed out. A dashed outline marks a node that arrives in a later milestone.
          </div>
        </section>
      </div>
    </div>
  );
}
