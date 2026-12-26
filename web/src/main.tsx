import { StrictMode, useCallback, useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { ApiError, type Me, api, message } from "./api";
import { Auth, TokenPage, isPage } from "./Auth";
import { Bill } from "./Bill";
import { Dashboard } from "./Dashboard";
import { Settings } from "./Settings";
import "./styles.css";

function useHash() {
  const [hash, setHash] = useState(location.hash);
  useEffect(() => {
    const on = () => setHash(location.hash);
    addEventListener("hashchange", on);
    return () => removeEventListener("hashchange", on);
  }, []);
  const [page = "", query = ""] = hash.replace(/^#\/?/, "").split("?");
  return { page, token: new URLSearchParams(query).get("token") };
}

function App() {
  const { page, token } = useHash();
  // undefined: cargando; null: sin sesión.
  const [me, setMe] = useState<Me | null>();
  const [error, setError] = useState<string>();
  const load = useCallback(async () => {
    try {
      setMe(await api<Me>("GET", "/me"));
      setError(undefined);
    } catch (e) {
      if (e instanceof ApiError && e.status === 401) setMe(null);
      else setError(message(e));
    }
  }, []);
  useEffect(() => void load(), [load]);

  const tokenPage = isPage(page) && token ? page : undefined;
  return (
    <>
      <header>
        <a href="#/" className="brand">
          <img src="/icon.svg" alt="" width={28} height={28} /> <h1>Wattmarea</h1>
        </a>
        {me && (
          <nav>
            <a href="#/" aria-current={page === "" ? "page" : undefined}>
              Panel
            </a>
            <a href="#/factura" aria-current={page === "factura" ? "page" : undefined}>
              Factura
            </a>
            <a href="#/ajustes" aria-current={page === "ajustes" ? "page" : undefined}>
              Ajustes
            </a>
            <button
              className="link"
              onClick={async () => {
                try {
                  await api("POST", "/auth/logout");
                  setMe(null);
                } catch (e) {
                  setError(message(e));
                }
              }}
            >
              Salir
            </button>
          </nav>
        )}
      </header>
      <main>
        {error && <p className="note bad">⚠ {error}</p>}
        {tokenPage && token ? (
          <TokenPage key={token} page={tokenPage} token={token} />
        ) : me === undefined ? (
          !error && <p>Cargando…</p>
        ) : me === null ? (
          <Auth onLogin={() => void load()} />
        ) : page === "ajustes" ? (
          <Settings me={me} reloadMe={() => void load()} />
        ) : page === "factura" ? (
          <Bill />
        ) : (
          <Dashboard />
        )}
      </main>
      {me && (
        <footer>
          <a href="https://github.com/OOTTEE/wattmarea/blob/main/CHANGELOG.md" target="_blank" rel="noreferrer">
            Wattmarea {me.version}
          </a>
        </footer>
      )}
    </>
  );
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
