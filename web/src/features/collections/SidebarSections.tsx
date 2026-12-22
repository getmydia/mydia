import { useQuery } from "@tanstack/react-query";
import { useT } from "../../i18n";
import { sectionsQuery } from "./api";
import { HeroIcon } from "./heroIcons";

type LinkProps = { to: string; id?: string; className?: string; children: React.ReactNode };

/**
 * The sidebar's pinned sections (Elixir `Layouts.app`'s `@sections`), one
 * nav item each with its icon and count. The shell passes its own link
 * component so active highlighting matches the other items.
 */
export function SidebarSections({ Link }: { Link: (props: LinkProps) => React.ReactNode }) {
  const sections = useQuery(sectionsQuery);
  return (
    <>
      {(sections.data ?? []).map((s) => (
        <li key={s.id}>
          <Link id={`nav-section-${s.id}`} to={`/sections/${s.id}`}>
            <HeroIcon name={s.sidebar_icon || "hero-squares-2x2"} className="h-4 w-4" />
            <span className="flex-1">{s.name}</span>
            <span
              id={`nav-section-count-${s.id}`}
              className="text-xs tabular-nums text-base-content/50"
              aria-hidden="true"
            >
              {s.count}
            </span>
          </Link>
        </li>
      ))}
    </>
  );
}

/** The "+" beside the Library heading: `/sections/new`. */
export function AddSectionButton({ Link }: { Link: (props: LinkProps) => React.ReactNode }) {
  const t = useT();
  return (
    <Link id="nav-add-section" to="/sections/new" className="btn btn-ghost btn-xs btn-square">
      <span className="sr-only">{t("Add section")}</span>
      <HeroIcon name="plus" className="h-4 w-4" />
    </Link>
  );
}
