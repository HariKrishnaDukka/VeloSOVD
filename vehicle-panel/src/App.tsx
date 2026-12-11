import { useCallback, useEffect, useRef, useState } from "react";
import {
  ZONES,
  clearFault,
  hex,
  setFault,
  setSignal,
  snapshot,
  type Ecu,
  type Signal,
  type Zone,
} from "./api";

type ZoneState = { data?: Zone; error?: string };

const errorText = (e: unknown) => (typeof e === "string" ? e : String(e));

export default function App() {
  const [zones, setZones] = useState<Record<string, ZoneState>>({});
  const [message, setMessage] = useState<string>();
  const busy = useRef(false);

  const refresh = useCallback(async () => {
    if (busy.current) return;
    busy.current = true;
    const next: Record<string, ZoneState> = {};
    await Promise.all(
      ZONES.map(async (zone) => {
        try {
          next[zone] = { data: await snapshot(zone) };
        } catch (e) {
          next[zone] = { error: errorText(e) };
        }
      }),
    );
    setZones(next);
    busy.current = false;
  }, []);

  useEffect(() => {
    void refresh();
    const timer = setInterval(() => void refresh(), 2000);
    return () => clearInterval(timer);
  }, [refresh]);

  const act = async (what: string, run: () => Promise<unknown>) => {
    try {
      await run();
      setMessage(`${what}: OK`);
    } catch (e) {
      setMessage(`${what}: ${errorText(e)}`);
    }
    await refresh();
  };

  return (
    <div className="min-h-screen p-4">
      <header className="mb-4 flex items-baseline justify-between">
        <div>
          <div className="eyebrow">VeloSOVD · virtual vehicle</div>
          <h1 className="text-xl font-semibold">Vehicle Panel</h1>
        </div>
        <div className="text-xs text-slate-400">
          Writes go to the ECU control sockets, not to the SOVD server.
        </div>
      </header>
      {message && (
        <div className="card mb-4 px-3 py-2 font-mono text-sm" role="status">
          {message}
        </div>
      )}
      <div className="grid gap-4 lg:grid-cols-2">
        {ZONES.map((zone) => (
          <section key={zone}>
            <div className="eyebrow mb-2">Zone {zone}</div>
            {zones[zone]?.error && (
              <div className="card border-red-700 p-3 text-sm text-red-300">
                {zones[zone].error}
                <div className="mt-1 text-xs text-slate-400">
                  Start the stack: sudo tools/dev_stack.sh up
                </div>
              </div>
            )}
            {zones[zone]?.data?.ecus.map((ecu) => (
              <EcuCard key={ecu.id} zone={zone} ecu={ecu} act={act} />
            ))}
          </section>
        ))}
      </div>
    </div>
  );
}

type Act = (what: string, run: () => Promise<unknown>) => Promise<void>;

function EcuCard({ zone, ecu, act }: { zone: string; ecu: Ecu; act: Act }) {
  const [code, setCode] = useState("");
  const [status, setStatus] = useState("0x09");

  const parsedStatus = /^(0x)?[0-9a-fA-F]{1,2}$/.test(status)
    ? parseInt(status.replace(/^0x/i, ""), 16)
    : null;
  const codeOk = /^[A-Za-z0-9]{1,40}$/.test(code);

  return (
    <div className="card mb-3 p-3">
      <h2 className="mb-2 font-semibold">{ecu.id}</h2>
      {ecu.signals.length === 0 && (
        <div className="mb-2 text-xs text-slate-400">No signals configured.</div>
      )}
      {ecu.signals.map((s) => (
        <SignalRow
          key={`${s.name}:${s.value}:${s.raw}`}
          signal={s}
          onSet={(v) => act(`${ecu.id} ${s.name}`, () => setSignal(zone, ecu.id, s.name, v))}
        />
      ))}
      <div className="eyebrow mt-3 mb-1">Faults</div>
      {ecu.faults.length === 0 && <div className="text-xs text-slate-400">none</div>}
      {ecu.faults.map((f) => (
        <div key={f.code} className="mb-1 flex items-center gap-2 font-mono text-sm">
          <span className="w-16">{f.code}</span>
          <span className="text-slate-400">status {hex(f.status)}</span>
          <button
            className="btn btn-danger ml-auto"
            onClick={() => act(`${ecu.id} clear ${f.code}`, () => clearFault(zone, ecu.id, f.code))}
          >
            Clear
          </button>
        </div>
      ))}
      <div className="mt-2 flex flex-wrap items-center gap-2">
        <input
          className="field w-24"
          placeholder="P0171"
          value={code}
          onChange={(e) => setCode(e.target.value.toUpperCase())}
        />
        <input
          className="field w-20"
          placeholder="0x09"
          value={status}
          onChange={(e) => setStatus(e.target.value)}
        />
        <button
          className="btn"
          disabled={!codeOk || parsedStatus === null}
          onClick={() =>
            act(`${ecu.id} set fault ${code}`, () => setFault(zone, ecu.id, code, parsedStatus))
          }
        >
          Set fault
        </button>
        <button
          className="btn btn-danger"
          disabled={ecu.faults.length === 0}
          onClick={() => act(`${ecu.id} clear all`, () => clearFault(zone, ecu.id, null))}
        >
          Clear all
        </button>
      </div>
    </div>
  );
}

// The row is keyed by the value read back from the ECU, so it resets after every
// change; while the user is dragging, a poll with an unchanged value leaves it alone.
function SignalRow({ signal, onSet }: { signal: Signal; onSet: (v: number) => void }) {
  const [draft, setDraft] = useState(String(signal.value));
  const number = Number(draft);
  const valid = draft.trim() !== "" && Number.isFinite(number);
  const span = signal.max - signal.min;
  const step = span > 1000 ? 1 : span > 20 ? 0.5 : 0.01;

  return (
    <div className="mb-2">
      <div className="flex items-baseline justify-between text-sm">
        <span>{signal.name}</span>
        <span className="font-mono text-xs text-slate-400">
          {hex(signal.did, 4)} · raw 0x{signal.raw}
        </span>
      </div>
      <div className="flex items-center gap-2">
        <input
          type="range"
          className="flex-1"
          min={signal.min}
          max={signal.max}
          step={step}
          value={valid ? Math.min(Math.max(number, signal.min), signal.max) : signal.min}
          onChange={(e) => setDraft(e.target.value)}
          onPointerUp={() => valid && onSet(number)}
          onKeyUp={(e) => e.key.startsWith("Arrow") && valid && onSet(number)}
        />
        <input
          className="field w-24 text-right"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && valid && onSet(number)}
        />
        <span className="w-10 text-xs text-slate-400">{signal.unit}</span>
        <button className="btn" disabled={!valid} onClick={() => onSet(number)}>
          Set
        </button>
      </div>
    </div>
  );
}
