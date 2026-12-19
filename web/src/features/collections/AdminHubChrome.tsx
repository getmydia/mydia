import { Link } from "@tanstack/react-router";
import type { ReactNode } from "react";
import { useT } from "../../i18n";
import { HeroIcon } from "./heroIcons";

type T = ReturnType<typeof useT>;
type Page = { key: string; icon: string; to: string; label: (t: T) => string };

/** The first page, shown for an unknown `page`. */
const REQUESTS: Page = {
  key: "requests",
  icon: "inbox-stack",
  to: "/admin/requests",
  label: (t) => t("Requests"),
};

/** The `administration` hub's pages (`MydiaWeb.AdminNav`), in sidebar order. */
const ADMINISTRATION: Page[] = [
  REQUESTS,
  { key: "jobs", icon: "queue-list", to: "/admin/jobs", label: (t) => t("Background Jobs") },
  {
    key: "release_blacklist",
    icon: "no-symbol",
    to: "/admin/release-blacklist",
    label: (t) => t("Release Blacklist"),
  },
  {
    key: "duplicates",
    icon: "document-duplicate",
    to: "/admin/duplicates",
    label: (t) => t("Duplicates"),
  },
  { key: "trash", icon: "trash", to: "/admin/trash", label: (t) => t("Trash") },
  {
    key: "smart_space",
    icon: "sparkles",
    to: "/admin/smart-space",
    label: (t) => t("Smart Space"),
  },
];

/**
 * `AdminComponents.admin_page/1` for a page of the Administration hub: the
 * hub as the `h1`, the hub's pages as lifted tabs (a switcher below `xl`) and
 * a bordered panel holding the page's description and body.
 */
export function AdministrationPage({
  page,
  description,
  children,
}: {
  page: string;
  description: string;
  children: ReactNode;
}) {
  const t = useT();
  const current = ADMINISTRATION.find((p) => p.key === page) ?? REQUESTS;
  const hub = t("Administration");
  const pagesLabel = t("%{hub} pages", { hub });
  return (
    <>
      <div
        id="admin-page-header"
        className="relative z-[25] mb-6 flex flex-col gap-4 md:flex-row md:items-center md:justify-between"
      >
        <h1 id="admin-page-title" className="text-3xl font-bold">
          {hub}
        </h1>
      </div>

      <nav
        id="admin-page-tabs"
        aria-label={pagesLabel}
        className="tabs tabs-lift relative z-10 -mb-px max-xl:hidden"
      >
        {ADMINISTRATION.map((tab) => (
          <Link
            key={tab.key}
            id={`admin-tab-${tab.key}`}
            to={tab.to}
            aria-current={tab.key === current.key ? "page" : undefined}
            className={`tab gap-1.5 whitespace-nowrap ${tab.key === current.key ? "tab-active" : ""}`}
          >
            <HeroIcon name={tab.icon} className="hidden size-4 2xl:inline-block" />
            {tab.label(t)}
          </Link>
        ))}
      </nav>

      <nav id="admin-page-switcher" aria-label={pagesLabel} className="flex xl:hidden">
        <div className="dropdown z-20 -mb-px">
          {/** biome-ignore lint/a11y/useSemanticElements: mirrors Elixir markup (UI parity) */}
          <div
            id="admin-page-switcher-trigger"
            tabIndex={0}
            role="button"
            className="flex h-10 cursor-pointer items-center gap-2 rounded-t-box border border-b-0 border-base-300 bg-base-100 px-4 font-medium focus-visible:outline-2 focus-visible:outline-primary"
          >
            <HeroIcon name={current.icon} className="size-4" />
            {current.label(t)}
            <HeroIcon name="chevron-down" className="size-4 opacity-60" />
          </div>
          <ul
            tabIndex={-1}
            className="dropdown-content menu mt-1 w-64 rounded-box border border-base-300 bg-base-200 p-2 shadow-lg"
          >
            {ADMINISTRATION.map((tab) => (
              <li key={tab.key}>
                <Link
                  id={`admin-switcher-${tab.key}`}
                  to={tab.to}
                  aria-current={tab.key === current.key ? "page" : undefined}
                  className={tab.key === current.key ? "menu-active" : undefined}
                >
                  <HeroIcon name={tab.icon} className="h-4 w-4 opacity-60" />
                  {tab.label(t)}
                </Link>
              </li>
            ))}
          </ul>
        </div>
      </nav>

      <div
        id="admin-page-body"
        className="space-y-4 rounded-box rounded-tl-none border border-base-300 bg-base-100 p-3 sm:p-4 xl:p-6"
      >
        <p id="admin-page-description" className="text-base-content/70">
          {description}
        </p>
        {children}
      </div>
    </>
  );
}
