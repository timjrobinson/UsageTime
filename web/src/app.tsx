import { useEffect, useState } from "preact/hooks";
import { Unauthorized, setToken } from "./api";
import { Day } from "./pages/Day";
import { Rules } from "./pages/Rules";
import { SettingsPage } from "./pages/Settings";
import { Trends } from "./pages/Trends";
import { today } from "./util";

function useRoute(): string[] {
  const read = () => location.hash.replace(/^#\/?/, "").split("/").filter(Boolean);
  const [route, setRoute] = useState(read);
  useEffect(() => {
    const on = () => setRoute(read());
    addEventListener("hashchange", on);
    return () => removeEventListener("hashchange", on);
  }, []);
  return route;
}

/** Shown when the server was started with --token and we do not have it yet. */
function TokenGate() {
  const [value, setValue] = useState("");
  return (
    <div class="gate">
      <form
        class="card"
        onSubmit={(e) => {
          e.preventDefault();
          setToken(value.trim());
          location.reload();
        }}
      >
        <h2>This server needs a token</h2>
        <p class="muted">Enter the token the server was started with. It is kept in this browser only.</p>
        <input type="password" value={value} onInput={(e) => setValue(e.currentTarget.value)} placeholder="Token" autofocus />
        <button class="primary" type="submit">Continue</button>
      </form>
    </div>
  );
}

export function App() {
  const route = useRoute();
  const [locked, setLocked] = useState(false);
  useEffect(() => {
    const on = (e: PromiseRejectionEvent) => {
      if (e.reason instanceof Unauthorized) setLocked(true);
    };
    addEventListener("unhandledrejection", on);
    return () => removeEventListener("unhandledrejection", on);
  }, []);
  if (locked) return <TokenGate />;

  const page = route[0] ?? "day";
  const tabs: [string, string, string][] = [
    ["day", "#/day", "Day"],
    ["trends", "#/trends", "Trends"],
    ["rules", "#/rules", "Classify"],
    ["settings", "#/settings", "Settings"],
  ];
  return (
    <>
      <header class="top">
        <a class="brand" href="#/day">
          <svg viewBox="0 0 32 32" width="22" height="22" aria-hidden="true">
            <circle cx="16" cy="16" r="14" fill="var(--sp2)" />
            <path d="M16 8v8h6" fill="none" stroke="var(--bg)" stroke-width="3" stroke-linecap="round" stroke-linejoin="round" />
          </svg>
          UsageTime
        </a>
        <nav>
          {tabs.map(([key, href, label]) => (
            <a href={href} class={page === key ? "on" : ""}>
              {label}
            </a>
          ))}
        </nav>
      </header>
      <main>
        {page === "day" && <Day date={route[1] ?? today()} onLocked={() => setLocked(true)} />}
        {page === "trends" && <Trends days={Number(route[1]) || 14} onLocked={() => setLocked(true)} />}
        {page === "rules" && <Rules onLocked={() => setLocked(true)} />}
        {page === "settings" && <SettingsPage onLocked={() => setLocked(true)} />}
      </main>
    </>
  );
}
