import { useEffect } from "react";

/** Elixir's root layout title: `<page_title> · Mydia`. */
export function usePageTitle(title: string | null | undefined) {
  useEffect(() => {
    if (title) {
      document.title = `${title} · Mydia`;
    }
  }, [title]);
}
