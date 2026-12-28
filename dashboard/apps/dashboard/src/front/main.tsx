import React from "react";
import ReactDOM from "react-dom/client";
import { Activity, FlaskConical, Hexagon, KeyRound, LayoutGrid, Network, Plug, Route, Server } from "lucide-react";
import { direction, language, t } from "./i18n";
import { Session, Logout } from "./login";
import { Overview } from "./overview";
import { Statistics } from "./statistics";
import { Checks } from "./checks";
import { BackendsPage, ClassifiersPage, McpPage, ModelsPage } from "./settings";
import { TokensPage } from "./settings/tokens";
import { RSC } from "./resource";
import "./styles.css";

document.documentElement.lang = language;
document.documentElement.dir = direction(language);
document.title = t[RSC.APP_BRAND_NAME_TEXT];

const pages = {
  overview: { label: RSC.APP_SHELL_OVERVIEW_TEXT, icon: LayoutGrid, View: Overview },
  statistics: { label: RSC.APP_SHELL_STATISTICS_TEXT, icon: Activity, View: Statistics },
  models: { label: RSC.APP_SHELL_MODELS_TEXT, icon: Network, View: ModelsPage },
  backends: { label: RSC.APP_SHELL_BACKENDS_TEXT, icon: Server, View: BackendsPage },
  classifiers: { label: RSC.APP_SHELL_CLASSIFIERS_TEXT, icon: Route, View: ClassifiersPage },
  mcp: { label: RSC.APP_SHELL_MCP_TEXT, icon: Plug, View: McpPage },
  tokens: { label: RSC.APP_SHELL_TOKENS_TEXT, icon: KeyRound, View: TokensPage },
  checks: { label: RSC.APP_SHELL_CHECKS_TEXT, icon: FlaskConical, View: Checks },
};
type Page = keyof typeof pages;
function activePage(): Page {
  const requested = location.hash.slice(1);
  if (requested.startsWith("statistics/")) return "statistics";
  if (requested === "checks/mesh") return "checks";
  if (requested === "settings") return "models";
  if (requested.startsWith("tokens/")) return "tokens";
  return Object.hasOwn(pages, requested) ? requested as Page : "overview";
}

function App() {
  const [page, setPage] = React.useState(activePage);
  React.useEffect(() => {
    const update = () => setPage(activePage());
    window.addEventListener("hashchange", update);
    return () => window.removeEventListener("hashchange", update);
  }, []);
  const { label, View } = pages[page];
  return (
    <div className="frame">
      <aside className="sidebar">
        <a className="brand" href="#overview">
          <span className="brand-icon"><Hexagon size={17} aria-hidden="true" /></span>
          <span>{t[RSC.APP_BRAND_NAME_TEXT]}</span>
        </a>
        <nav aria-label={t[RSC.APP_SHELL_NAV_LABEL]}>
          {Object.entries(pages).map(([id, item]) => <a key={id} href={`#${id}`} aria-current={page === id ? "page" : undefined}>
            <item.icon size={15} aria-hidden="true" />{t[item.label]}
          </a>)}
        </nav>
        <div className="sidebar-footer"><Activity size={15} aria-hidden="true" />{t[RSC.APP_SHELL_LOCAL_TEXT]}</div>
      </aside>
      <main className="workspace">
        <header className="topbar">
          <span>{t[RSC.APP_SHELL_LOCAL_TEXT]}</span>
          <span className="breadcrumb-divider" aria-hidden="true" />
          <strong>{t[label]}</strong>
          <Logout />
        </header>
        <View />
      </main>
    </div>
  );
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(<Session><App /></Session>);
