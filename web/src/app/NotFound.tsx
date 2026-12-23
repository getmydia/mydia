import { Link } from "@tanstack/react-router";
import { useT } from "../i18n";

export function NotFound() {
  const t = useT();
  return (
    <div className="space-y-4 py-16 text-center">
      <h1 className="text-3xl font-bold">{t("Page not found")}</h1>
      <p>{t("The page you asked for does not exist.")}</p>
      <Link to="/" className="btn btn-primary">
        {t("Back home")}
      </Link>
    </div>
  );
}
