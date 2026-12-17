import { type ReactNode, useEffect } from "react";

/** The centred card the sign-in, second-factor and setup pages share. */
export function AuthCard({
  wide = false,
  title,
  children,
}: {
  wide?: boolean;
  /** The document title's page part: Elixir's `<title>` is `<page_title> · Mydia`. */
  title: string;
  children: ReactNode;
}) {
  useEffect(() => {
    document.title = `${title} · Mydia`;
  }, [title]);
  return (
    <div className="flex min-h-screen items-center justify-center bg-base-200">
      <div className={`card w-full bg-base-100 shadow-xl ${wide ? "max-w-2xl" : "max-w-md"}`}>
        <div className="card-body">{children}</div>
      </div>
    </div>
  );
}
