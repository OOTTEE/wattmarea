import { useState } from "react";

const KEY = "wattmarea-taxes";
/** `no` and `yes` are the values from when it was a switch. */
export type Mode = "no" | "yes" | "full";
const saved = (): Mode => {
  const v = localStorage.getItem(KEY);
  return v === "no" || v === "full" ? v : "yes";
};

/** What the amounts include. It is remembered in this browser and applies to every page. */
export function useAmounts() {
  const [mode, setMode] = useState(saved);
  const select = (
    <select
      className="amounts"
      aria-label="Qué incluyen los importes"
      value={mode}
      onChange={(e) => {
        localStorage.setItem(KEY, e.target.value);
        setMode(e.target.value as Mode);
      }}
    >
      <option value="no">Sin impuestos</option>
      <option value="yes">Con impuestos</option>
      <option value="full">Coste completo</option>
    </select>
  );
  return { taxes: mode !== "no", full: mode === "full", select };
}
