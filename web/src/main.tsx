import { StrictMode, useCallback, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { ApiError, type Me, api, message } from "./api";
import { Auth, TokenPage, isPage } from "./Auth";
import { Bill } from "./Bill";
import { Appliances } from "./Appliances";
import { Consumption } from "./Consumption";
import { Settings } from "./Settings";
import { Today } from "./Today";
import "./styles.css";
import { t } from "./i18n";

const PAGES: [string, string][] = [
  ["", t("Hoy")],
  ["consumo", t("Consumo")],
  ["aparatos", t("Aparatos")],
  ["factura", t("Factura")],
  ["ajustes", t("Ajustes")],
];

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
  // undefined: loading; null: no session.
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

  const main = useRef<HTMLElement>(null);
  const shownPage = useRef(page);
  useEffect(() => {
    const name = me ? (PAGES.find(([id]) => id === page)?.[1] ?? t("Hoy")) : undefined;
    document.title = name ? `${name} · Wattmarea` : "Wattmarea";
    if (shownPage.current === page) return;
    // Without a reload, the browser neither announces that the page is another one nor scrolls to the top.
    shownPage.current = page;
    main.current?.focus({ preventScroll: true });
    scrollTo(0, 0);
  }, [page, me]);

  const tokenPage = isPage(page) && token ? page : undefined;
  return (
    <>
      <header>
        <a href="#/" className="brand">
          <img src="/icon.svg" alt="" width={28} height={28} /> <h1>Wattmarea</h1>
        </a>
        {me && (
          <nav>
            {PAGES.map(([id, name]) => (
              <a key={id} href={`#/${id}`} aria-current={page === id ? "page" : undefined}>
                {name}
              </a>
            ))}
          </nav>
        )}
      </header>
      <main ref={main} tabIndex={-1}>
        {error && <p className="note bad">⚠ {error}</p>}
        {tokenPage && token ? (
          <TokenPage key={token} page={tokenPage} token={token} />
        ) : me === undefined ? (
          !error && <p>{t("Cargando…")}</p>
        ) : me === null ? (
          <Auth onLogin={() => void load()} />
        ) : page === "ajustes" ? (
          <Settings
            me={me}
            reloadMe={() => void load()}
            logout={async () => {
              await api("POST", "/auth/logout");
              setMe(null);
            }}
          />
        ) : page === "consumo" ? (
          <Consumption />
        ) : page === "aparatos" ? (
          <Appliances />
        ) : page === "factura" ? (
          <Bill />
        ) : (
          <Today />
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
